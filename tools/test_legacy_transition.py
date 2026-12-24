"""Focused tests for tools/legacy_transition.py and its workflow steps. They
build synthetic archives and fake builds, run no ob binary and use no
network."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import legacy_transition as t  # noqa: E402

d = t.d
ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / '.github' / 'workflows' / 'distribution-check.yml'
RELEASE = 'https://github.com/openbindings/ob/releases/download/v0.1.0/'
LINUX = 'x86_64-unknown-linux-gnu'
WINDOWS = 'x86_64-pc-windows-msvc'
MAC = 'aarch64-apple-darwin'
WINDOWS_ARM = 'aarch64-pc-windows-msvc'
REG = tarfile.REGTYPE


def elf(machine=0x3E, tail=b''):
    head = bytearray(64)
    head[:6] = b'\x7fELF\x02\x01'
    head[18:20] = machine.to_bytes(2, 'little')
    return bytes(head) + tail


def pe(machine=0x8664):
    head = bytearray(256)
    head[:2] = b'MZ'
    head[0x3C:0x40] = (0x80).to_bytes(4, 'little')
    head[0x80:0x86] = b'PE\0\0' + machine.to_bytes(2, 'little')
    return bytes(head)


OLD, NEW = elf(tail=b'0.1.0 build'), elf(tail=b'preview build')


def tar_of(*entries):
    """A .tar.gz of (name, data, type) entries."""
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode='w:gz') as archive:
        for name, data, kind in entries:
            info = tarfile.TarInfo(name)
            info.type = kind
            if kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
                info.linkname = 'LICENSE'
            if kind == REG:
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
            else:
                archive.addfile(info)
    return raw.getvalue()


def zip_of(*entries):
    """A .zip of (name, data, mode) entries."""
    raw = io.BytesIO()
    with zipfile.ZipFile(raw, 'w') as archive:
        for name, data, mode in entries:
            info = zipfile.ZipInfo(name)
            info.create_system = 3
            info.external_attr = mode << 16
            archive.writestr(info, data)
    return raw.getvalue()


def quiet(argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        status = t.main(argv)
    return status, out.getvalue(), err.getvalue()


class Scratch(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name).resolve()

    def pin(self, target, data):
        """Write data as the target's archive in its own directory and pin
        its digest for this test."""
        name = t.LEGACY[target][0]
        path = self.dir / 'archive' / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(data)
        patch = mock.patch.dict(t.LEGACY, {target: (name, hashlib.sha256(data).hexdigest())})
        patch.start()
        self.addCleanup(patch.stop)
        return path

    def build(self, data, name='ob'):
        path = self.dir / 'build' / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(data)
        return path


class Pins(unittest.TestCase):
    def test_five_targets_are_pinned_and_windows_arm64_is_not(self):
        self.assertEqual(t.LEGACY.keys(), d.TARGETS.keys() - {WINDOWS_ARM})

    def test_the_pins_are_the_legacy_checksums(self):
        self.assertEqual(dict(t.LEGACY.values()), d.read_sums(ROOT / 'legacy-checksums.txt'))

    def test_each_name_follows_the_release_pattern(self):
        systems = {'macos': 'darwin', 'linux': 'linux', 'windows': 'windows'}
        arches = {'x86_64': 'amd64', 'arm64': 'arm64'}
        for target, (name, _) in t.LEGACY.items():
            system, arch, _ = d.TARGETS[target]
            extension = 'zip' if system == 'windows' else 'tar.gz'
            self.assertEqual(name, f'ob_0.1.0_{systems[system]}_{arches[arch]}.{extension}')


class Unavailable(Scratch):
    def test_windows_arm64_is_refused_before_any_input_is_read(self):
        with mock.patch.object(t, 'read_regular', side_effect=AssertionError('an input was read')):
            status, out, _ = quiet(['--archive', str(self.dir / 'ob_0.1.0_windows_arm64.zip'),
                                    '--binary', str(self.dir / 'ob.exe'), '--target', WINDOWS_ARM,
                                    '--work', str(self.dir / 'work')])
        self.assertEqual(status, 2)
        self.assertTrue(out.startswith(f'unavailable | {WINDOWS_ARM} |'), out)
        self.assertFalse((self.dir / 'work').exists())

    def test_a_windows_arm64_binary_gets_no_substitute(self):
        archive = self.pin(WINDOWS, zip_of(('ob.exe', pe(), 0o100755)))
        binary = self.build(pe(0xAA64), 'ob.exe')
        with mock.patch.object(t, 'legacy_archive', side_effect=AssertionError('the archive was read')):
            status, out, _ = quiet(['--archive', str(archive), '--binary', str(binary),
                                    '--work', str(self.dir / 'work')])
        self.assertEqual(status, 2)
        self.assertTrue(out.startswith(f'unavailable | {WINDOWS_ARM} |'), out)
        self.assertFalse((self.dir / 'work').exists())


class Verification(Scratch):
    def test_the_pinned_archive_passes(self):
        data = tar_of(('ob', OLD, REG))
        self.assertEqual(t.legacy_archive(self.pin(LINUX, data), LINUX), data)

    def test_a_changed_byte_is_refused(self):
        path = self.pin(LINUX, tar_of(('ob', OLD, REG)))
        data = bytearray(path.read_bytes())
        data[len(data) // 2] ^= 0xFF
        path.write_bytes(data)
        with self.assertRaisesRegex(d.Failure, 'SHA-256'):
            t.legacy_archive(path, LINUX)

    def test_another_targets_archive_is_refused(self):
        data = tar_of(('ob', OLD, REG))
        path = self.pin(LINUX, data)
        with self.assertRaisesRegex(d.Failure, 'needs'):
            t.legacy_archive(path, MAC)
        renamed = path.with_name(t.LEGACY[MAC][0])
        renamed.write_bytes(data)
        with self.assertRaisesRegex(d.Failure, 'SHA-256'):
            t.legacy_archive(renamed, MAC)

    def test_links_directories_and_large_files_are_refused(self):
        path = self.pin(LINUX, tar_of(('ob', OLD, REG)))
        with mock.patch.object(t, 'ARCHIVE_LIMIT', 10):
            with self.assertRaisesRegex(d.Failure, 'larger'):
                t.legacy_archive(path, LINUX)
        folder = self.dir / 'folder' / path.name
        folder.mkdir(parents=True)
        with self.assertRaisesRegex(d.Failure, 'regular'):
            t.legacy_archive(folder, LINUX)
        link = self.dir / 'link' / path.name
        link.parent.mkdir()
        try:
            link.symlink_to(path)
        except OSError:
            self.skipTest('this host cannot make symbolic links')
        with self.assertRaisesRegex(d.Failure, 'regular'):
            t.legacy_archive(link, LINUX)


class VerifyOnly(Scratch):
    def test_the_pinned_archive_is_verified_and_not_parsed(self):
        archive = self.pin(LINUX, tar_of(('ob', OLD, REG)))
        with mock.patch.object(t, 'payload', side_effect=AssertionError('the archive was parsed')):
            status, out, _ = quiet(['--verify-only', '--target', LINUX, '--archive', str(archive)])
        self.assertEqual(status, 0)
        self.assertEqual(out, f'verified | {LINUX} | {archive.name} | SHA-256 {t.LEGACY[LINUX][1]}\n')

    def test_a_misnamed_or_changed_archive_exits_2(self):
        archive = self.pin(LINUX, tar_of(('ob', OLD, REG)))
        status, _, err = quiet(['--verify-only', '--target', WINDOWS, '--archive', str(archive)])
        self.assertEqual((status, 'needs' in err), (2, True), err)
        archive.write_bytes(archive.read_bytes() + b'\0')
        status, _, err = quiet(['--verify-only', '--target', LINUX, '--archive', str(archive)])
        self.assertEqual((status, 'SHA-256' in err), (2, True), err)

    def test_windows_arm64_is_unavailable(self):
        status, out, _ = quiet(['--verify-only', '--target', WINDOWS_ARM,
                                '--archive', str(self.dir / 'ob_0.1.0_windows_arm64.zip')])
        self.assertEqual(status, 2)
        self.assertTrue(out.startswith(f'unavailable | {WINDOWS_ARM} |'), out)

    def test_the_arguments_must_fit_the_mode(self):
        archive = str(self.dir / 'a.tar.gz')
        for argv in (['--verify-only', '--archive', archive],
                     ['--verify-only', '--target', LINUX, '--archive', archive, '--work', str(self.dir / 'work')],
                     ['--archive', archive, '--binary', str(self.dir / 'ob')]):
            with self.subTest(argv=argv):
                with self.assertRaises(SystemExit) as raised:
                    quiet(argv)
                self.assertEqual(raised.exception.code, 2)
        self.assertFalse((self.dir / 'work').exists())


class Payload(unittest.TestCase):
    def test_only_the_root_program_is_read(self):
        data = tar_of(('LICENSE', b'l', REG), ('README.md', b'r', REG), ('ob', OLD, REG))
        self.assertEqual(t.payload(data, 'a.tar.gz', 'ob'), OLD)
        data = zip_of(('LICENSE', b'l', 0o100644), ('ob.exe', pe(), 0o100755))
        self.assertEqual(t.payload(data, 'a.zip', 'ob.exe'), pe())

    def test_ambiguous_or_irregular_tar_entries_are_refused(self):
        cases = {
            'missing': [('LICENSE', b'l', REG)],
            'nested': [('bin/ob', OLD, REG)],
            'dot prefix': [('./ob', OLD, REG)],
            'traversal': [('../ob', OLD, REG)],
            'absolute': [('/ob', OLD, REG)],
            'backslash': [('bin\\ob', OLD, REG)],
            'repeated': [('ob', OLD, REG), ('ob', OLD, REG)],
            'other case': [('ob', OLD, REG), ('OB', OLD, REG)],
            'other depth': [('ob', OLD, REG), ('docs/ob', b'd', REG)],
            'symlink': [('ob', b'', tarfile.SYMTYPE)],
            'hard link': [('LICENSE', b'l', REG), ('ob', b'', tarfile.LNKTYPE)],
            'directory': [('ob', b'', tarfile.DIRTYPE)],
            'fifo': [('ob', b'', tarfile.FIFOTYPE)],
        }
        for case, entries in cases.items():
            with self.subTest(case=case):
                with self.assertRaises(d.Failure):
                    t.payload(tar_of(*entries), 'a.tar.gz', 'ob')

    def test_ambiguous_or_irregular_zip_entries_are_refused(self):
        cases = {
            'symlink': [('ob.exe', b'elsewhere', 0o120777)],
            'directory': [('ob.exe/', b'', 0o040755)],
            'other case': [('ob.exe', pe(), 0o100755), ('OB.EXE', pe(), 0o100755)],
            'nested': [('bin/ob.exe', pe(), 0o100755)],
        }
        for case, entries in cases.items():
            with self.subTest(case=case):
                with self.assertRaises(d.Failure):
                    t.payload(zip_of(*entries), 'a.zip', 'ob.exe')

    def test_limits_and_unreadable_bytes_are_refused(self):
        with mock.patch.object(t, 'BINARY_LIMIT', 8):
            with self.assertRaisesRegex(d.Failure, 'larger'):
                t.payload(tar_of(('ob', OLD, REG)), 'a.tar.gz', 'ob')
        with mock.patch.object(t, 'ENTRY_LIMIT', 2):
            with self.assertRaisesRegex(d.Failure, 'more than'):
                t.payload(tar_of(('a', b'', REG), ('b', b'', REG), ('ob', OLD, REG)), 'a.tar.gz', 'ob')
        for name in ('a.tar.gz', 'a.zip'):
            with self.assertRaisesRegex(d.Failure, 'cannot be read'):
                t.payload(b'not an archive', name, 'ob')


class Kinds(unittest.TestCase):
    def test_a_build_for_another_target_is_refused(self):
        self.assertEqual(t.check_kind(OLD, LINUX, 'it'), ('linux', 'x86_64'))
        self.assertEqual(t.check_kind(pe(), WINDOWS, 'it'), ('windows', 'x86_64'))
        for data, target in [(elf(0xB7), LINUX), (OLD, MAC), (pe(), LINUX), (pe(0xAA64), WINDOWS),
                             (b'#!/bin/sh\n', LINUX)]:
            with self.subTest(target=target, head=data[:4]):
                with self.assertRaises(d.Failure):
                    t.check_kind(data, target, 'it')


class Work(Scratch):
    def setUp(self):
        super().setUp()
        self.archive = self.pin(LINUX, b'archive')
        self.binary = self.build(NEW)

    def test_overlapping_directories_are_refused(self):
        for work in (self.archive.parent / 'work', self.binary.parent / 'work', ROOT / 'legacy-work', self.dir):
            with self.subTest(work=work):
                with self.assertRaisesRegex(d.Failure, 'inside|overlaps'):
                    t.prepare_work(work, self.archive, self.binary)
        for work in (self.archive.parent / 'work', self.binary.parent / 'work', ROOT / 'legacy-work'):
            self.assertFalse(work.exists(), work)

    def test_a_directory_in_use_is_refused_and_a_new_one_made(self):
        used = self.dir / 'used'
        used.mkdir()
        (used / 'kept').write_text('kept', encoding='utf-8')
        with self.assertRaisesRegex(d.Failure, 'not an empty directory'):
            t.prepare_work(used, self.archive, self.binary)
        self.assertTrue(t.prepare_work(self.dir / 'fresh', self.archive, self.binary).is_dir())


class Isolation(Scratch):
    def test_the_environment_carries_nothing_from_the_caller(self):
        work = self.dir / 'work'
        caller = {'GITHUB_TOKEN': 'secret-1', 'OB_TOKEN': 'secret-2', 'AWS_SECRET_ACCESS_KEY': 'secret-3',
                  'SSH_AUTH_SOCK': '/secret-4', 'HTTPS_PROXY': 'http://secret-5', 'HOME': '/secret-6'}
        with mock.patch.dict(os.environ, caller):
            env = t.Transition(work, LINUX, OLD, NEW).env()
        self.assertFalse([key for key, value in env.items() if 'secret' in value])
        self.assertFalse({'GITHUB_TOKEN', 'OB_TOKEN', 'AWS_SECRET_ACCESS_KEY', 'SSH_AUTH_SOCK'} & env.keys())
        self.assertEqual(env['PATH'], str(work / 'install' / 'bin'))
        self.assertEqual(env['OB_CONFIG_DIR'], str(work / 'config'))
        for key in ('HOME', 'USERPROFILE', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_STATE_HOME', 'XDG_CACHE_HOME',
                    'APPDATA', 'LOCALAPPDATA', 'TMPDIR', 'TEMP', 'TMP'):
            self.assertTrue(d.within(Path(env[key]), work), key)
        for key in ('HTTP_PROXY', 'https_proxy', 'ALL_PROXY'):
            self.assertEqual(env[key], t.CLOSED_PROXY)

    def test_snapshots_find_changes_removals_additions_and_links(self):
        root = self.dir / 'project'
        root.mkdir()
        (root / 'a').write_bytes(b'a')
        (root / 'b').write_bytes(b'b')
        before = t.snapshot(root)
        (root / 'a').write_bytes(b'A')
        (root / 'b').unlink()
        (root / 'c').mkdir()
        self.assertEqual(d.compare(before, t.snapshot(root)), (['a', 'b'], ['c']))
        if os.name != 'nt':
            (root / 'a').chmod(0o644)
            before = t.snapshot(root)
            (root / 'a').chmod(0o600)
            (root / 'c').rmdir()
            (root / 'c').symlink_to(root / 'a')
            self.assertEqual(d.compare(before, t.snapshot(root)), (['a', 'c'], []))


class Fake:
    """Stands in for distribution.run, answering as the 0.1.0 and preview
    builds would. overrides maps (build, *args) to a function of the working
    directory and environment that returns an exit status and output."""
    ANSWERS = {
        ('old', '--help'): (0, 'Initialize a project with ob init\n'),
        ('old', 'init'): (0, ''),
        ('old', 'create', 'api.json', '-o', 'old.json'): (0, ''),
        ('old', *t.VALIDATE_LEGACY): (0, 'old.json is valid OpenBindings 0.1.0\n'),
        ('new', '--version'): (0, 'ob 0.2.0-alpha.1 (OpenBindings 0.2.0, revision fb14d9f)\n'),
        ('new', 'validate', 'old.json'): (3, 'error ERR_UNSUPPORTED_VERSION 0.1.0\n'),
        ('new', 'fmt', 'old.json'): (3, 'error ERR_UNSUPPORTED_VERSION\n'),
        ('new', 'init', 'new.json', '--name', 'Stock'): (0, ''),
        ('new', 'source', 'add', 'new.json', 'api', '--from', 'api.json'): (0, ''),
        ('new', 'source', 'pull', 'new.json', 'api'): (0, ''),
        ('new', 'validate', 'new.json'): (0, ''),
        ('new', 'show', 'new.json'): (0, 'getStock\n'),
    }
    WRITES = {('old', 'create', 'api.json', '-o', 'old.json'): 'old.json',
              ('new', 'init', 'new.json', '--name', 'Stock'): 'new.json'}

    def __init__(self, test, overrides):
        self.test, self.overrides, self.calls = test, overrides, []

    def __call__(self, binary, args, env, cwd):
        binary, cwd = Path(binary), Path(cwd)
        self.test.assertTrue(binary.is_absolute())
        self.test.assertEqual(env['PATH'], str(binary.parent))
        self.test.assertFalse([key for key, value in env.items() if 'secret' in value])
        key = ('old' if binary.read_bytes() == OLD else 'new', *args)
        self.calls.append(key)
        if key in self.overrides:
            code, out = self.overrides[key](cwd, env)
        else:
            if key in self.WRITES:
                (cwd / self.WRITES[key]).write_text('{"synthetic": true}\n', encoding='utf-8')
            code, out = self.ANSWERS[key]
        return subprocess.CompletedProcess([str(binary), *args], code, out, '')


class Flow(Scratch):
    def setUp(self):
        super().setUp()
        self.archive = self.pin(LINUX, tar_of(('LICENSE', b'l', REG), ('ob', OLD, REG)))
        self.binary = self.build(NEW)
        self.work = self.dir / 'work'

    def qualify(self, here=('linux', 'x86_64'), overrides=None):
        fake = Fake(self, overrides or {})
        with mock.patch.object(d, 'run', fake), mock.patch.object(d, 'host', return_value=here), \
                mock.patch.dict(os.environ, {'GITHUB_TOKEN': 'secret-token'}):
            status, _, _ = quiet(['--archive', str(self.archive), '--binary', str(self.binary),
                                  '--work', str(self.work)])
        path = self.work / 'report.json'
        report = json.loads(path.read_text(encoding='utf-8')) if path.exists() else None
        return status, report, fake.calls

    def failed(self, report):
        return [check['check'] for check in report['checks'] if not check['passed']]

    def test_the_transition_qualifies(self):
        status, report, calls = self.qualify()
        self.assertEqual((status, report['verdict'], self.failed(report)), (0, 'qualified', []))
        self.assertEqual([build for build, *_ in calls], ['old'] * 4 + ['new'] * 8 + ['old'] * 2)
        self.assertEqual(report['binary']['version'], '0.2.0-alpha.1')
        self.assertEqual(d.read_state(self.work / 'install'), {'active': '0.1.0', 'previous': 'preview'})
        self.assertIn('a one-byte change to the archive is refused', [c['check'] for c in report['checks']])

    def test_a_preview_that_rewrites_the_legacy_document_fails(self):
        def rewrite(cwd, env):
            (cwd / 'old.json').write_text('{}\n', encoding='utf-8')
            return 3, 'ERR_UNSUPPORTED_VERSION\n'

        status, report, calls = self.qualify(overrides={('new', 'fmt', 'old.json'): rewrite})
        self.assertEqual((status, report['verdict']), (1, 'failed'))
        self.assertTrue(any('legacy project matches' in name for name in self.failed(report)))
        self.assertNotIn(('new', 'init', 'new.json', '--name', 'Stock'), calls)

    def test_a_preview_that_accepts_the_legacy_document_fails(self):
        status, report, calls = self.qualify(overrides={('new', 'validate', 'old.json'): lambda cwd, env: (0, 'ok\n')})
        self.assertEqual((status, report['verdict']), (1, 'failed'))
        self.assertNotIn(('new', 'fmt', 'old.json'), calls)

    def test_a_preview_that_changes_settings_fails(self):
        def change(cwd, env):
            (Path(env['OB_CONFIG_DIR']) / 'obq-settings.marker.json').write_text('{}\n', encoding='utf-8')
            return 0, ''

        status, report, _ = self.qualify(overrides={('new', 'validate', 'new.json'): change})
        self.assertEqual((status, report['verdict']), (1, 'failed'))
        self.assertTrue(any('OB_CONFIG_DIR matches' in name for name in self.failed(report)))

    def test_a_changed_install_stops_the_run(self):
        def tamper(cwd, env):
            (Path(env['PATH']) / 'ob').write_bytes(b'changed')
            return 0, ''

        status, report, calls = self.qualify(overrides={('old', 'init'): tamper})
        self.assertEqual((status, report['verdict']), (1, 'failed'))
        self.assertTrue(any('bin still runs' in name for name in self.failed(report)))
        self.assertEqual(len(calls), 2)

    def test_a_leaked_credential_fails(self):
        leak = {('new', 'show', 'new.json'): lambda cwd, env: (0, t.SYNTHETIC_CREDENTIAL)}
        status, report, _ = self.qualify(overrides=leak)
        self.assertEqual((status, self.failed(report)), (1, ['no output holds the synthetic credential']))

    def test_another_operating_system_runs_nothing(self):
        status, report, calls = self.qualify(here=('macos', 'arm64'))
        self.assertEqual((status, report['verdict'], calls), (1, 'untested', []))

    def test_emulation_does_not_qualify(self):
        status, report, _ = self.qualify(here=('linux', 'arm64'))
        self.assertEqual((status, report['verdict'], self.failed(report)), (1, 'not-qualified', []))

    def test_a_tampered_archive_is_refused_before_it_is_parsed(self):
        data = bytearray(self.archive.read_bytes())
        data[-1] ^= 1
        self.archive.write_bytes(data)
        with mock.patch.object(t, 'payload', side_effect=AssertionError('the archive was parsed')):
            status, report, calls = self.qualify()
        self.assertEqual((status, report, calls), (2, None, []))
        self.assertFalse(self.work.exists())

    def test_the_binary_must_differ_from_the_legacy_payload(self):
        self.binary.write_bytes(OLD)
        status, report, _ = self.qualify()
        self.assertEqual((status, report), (2, None))
        self.assertFalse(self.work.exists())


class Workflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = WORKFLOW.read_text(encoding='utf-8')

    def step(self, name):
        found = re.search(rf'(?m)^      - name: {re.escape(name)}\n((?:        .*\n)+)', self.text)
        self.assertIsNotNone(found, name)
        return found[1]

    def test_the_paths_cover_the_tool_its_tests_and_the_pins(self):
        paths = re.findall(r'(?m)^      - (\S+)$', re.search(r'(?m)^    paths:\n((?:      - .*\n)+)', self.text)[1])
        for path in ('tools/legacy_transition.py', 'tools/test_legacy_transition.py', 'tools/distribution.py',
                     'legacy-checksums.txt'):
            self.assertIn(path, paths)

    def test_the_matrix_names_each_pinned_archive_and_none_for_windows_arm64(self):
        entries = re.findall(r'(?m)^          - runner: \S+\n            target: (\S+)\n            required: \S+\n'
                             r'(?:            legacy-archive: (\S+)\n)?', self.text)
        self.assertEqual(dict(entries), {target: t.LEGACY[target][0] if target in t.LEGACY else ''
                                         for target in d.TARGETS})

    def test_the_tests_run_on_every_runner_before_the_builds(self):
        step = self.step('Test the legacy transition tool')
        self.assertNotIn('if:', step)
        self.assertIn('"$PYTHON" -I -B tools/test_legacy_transition.py\n', step)
        self.assertLess(self.text.index('Test the legacy transition tool'), self.text.index('Build the locked'))

    def test_python_runs_by_its_absolute_path(self):
        self.assertRegex(self.text, r'(?m)^      - uses: actions/setup-python@\S+ # \S+\n        id: python\n')
        for name in ('Test the legacy transition tool', 'Fetch and verify the ob v0.1.0 archive',
                     'Rehearse the transition from ob v0.1.0'):
            with self.subTest(step=name):
                step = self.step(name)
                self.assertIn('          PYTHON: ${{ steps.python.outputs.python-path }}\n', step)
                self.assertIn('if [ "$RUNNER_OS" = Windows ]; then PYTHON=$(cygpath -u "$PYTHON"); fi\n', step)
                self.assertNotRegex(step, r'(?m)^\s+python ')

    def test_the_archive_is_fetched_over_https_without_credentials_and_verified_first(self):
        step = self.step('Fetch and verify the ob v0.1.0 archive')
        self.assertIn("        if: matrix.legacy-archive != ''\n", step)
        self.assertIn('mkdir "$RUNNER_TEMP/ob-legacy-archive"\n', step)
        self.assertIn(f'"{RELEASE}$ARCHIVE"', step)
        for flag in ('curl -q ', '--fail', "--proto '=https'", "--proto-redir '=https'", '--max-time ',
                     f'--max-filesize {t.ARCHIVE_LIMIT} '):
            self.assertIn(flag, step)
        for word in ('--user', 'netrc', 'header', 'authorization', 'token', 'cookie', '--insecure', ' -k'):
            self.assertNotIn(word, step.lower())
        self.assertIn('--verify-only --target "$TARGET"', step)
        self.assertLess(step.index('curl'), step.index('--verify-only'))

    def test_the_rehearsal_follows_the_verification_and_reports_to_the_summary(self):
        step = self.step('Rehearse the transition from ob v0.1.0')
        self.assertIn("        if: matrix.legacy-archive != ''\n", step)
        for text in ('--archive "$RUNNER_TEMP/ob-legacy-archive/$ARCHIVE"', '--binary "$binary"',
                     '--work "$RUNNER_TEMP/ob-legacy-transition"', '"$GITHUB_STEP_SUMMARY"', 'exit "$status"'):
            self.assertIn(text, step)
        self.assertNotIn('curl', step)
        self.assertLess(self.text.index('Fetch and verify the ob v0.1.0 archive'),
                        self.text.index('Rehearse the transition from ob v0.1.0'))

    def test_windows_arm64_states_its_limitation_in_the_summary(self):
        step = self.step('Note the missing ob v0.1.0 archive')
        self.assertIn("        if: matrix.legacy-archive == ''\n", step)
        self.assertIn('untested', step)
        self.assertIn('"$GITHUB_STEP_SUMMARY"', step)
        self.assertNotIn('curl', step)


class Scope(unittest.TestCase):
    def test_the_tool_has_no_network_publishing_or_extraction_path(self):
        text = (ROOT / 'tools' / 'legacy_transition.py').read_text(encoding='utf-8')
        self.assertFalse(re.findall(r'(?m)^\s*(?:import|from)\s+(?:urllib|http|socket|ssl|ftplib|smtplib)\b', text))
        for word in ('extractall', '.extract(', 'shell=True', 'cargo publish', 'git push', 'git tag', 'gh release'):
            self.assertNotIn(word, text)


if __name__ == '__main__':
    unittest.main()
