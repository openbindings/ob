"""Focused tests for tools/distribution.py and its workflow. They need no ob binary."""
import contextlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest import mock
import zipfile

import distribution as d
import exercise_archive as consumer

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / '.github' / 'workflows' / 'distribution-check.yml'
PLATFORMS = WORKFLOW.with_name('platform-check.yml')
CI = ROOT / '.github' / 'workflows' / 'ci.yml'
UPLOAD = 'actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2'
# The GitHub-hosted runner each target qualifies on.
RUNNERS = {
    'aarch64-apple-darwin': 'macos-15',
    'x86_64-apple-darwin': 'macos-15-intel',
    'x86_64-pc-windows-msvc': 'windows-2025',
    'aarch64-pc-windows-msvc': 'windows-11-arm',
    'x86_64-unknown-linux-gnu': 'ubuntu-24.04',
    'aarch64-unknown-linux-gnu': 'ubuntu-24.04-arm',
}
LINUX = 'x86_64-unknown-linux-gnu'
WINDOWS = 'x86_64-pc-windows-msvc'
ALLOWED = {'LICENSE': 0o644, 'ob': 0o755}
# The public 0.2 commit CI builds as the predecessor.
PREDECESSOR = '788a0d87dadb7085ecf1c0d76d5b6fb61299093a'
VERSION_LINE = 'ob 1.0.0 (OpenBindings 0.2.0, revision 424df1a)\n'
ELF_X86_64 = b'\x7fELF\x02\x01' + bytes(12) + (0x3E).to_bytes(2, 'little') + bytes(44)


def tar_with(path, *entries):
    with tarfile.open(path, 'w:gz') as archive:
        for name, data, kind in entries:
            info = tarfile.TarInfo(name)
            info.type = kind
            if kind == tarfile.SYMTYPE:
                info.linkname = 'elsewhere'
            if kind == tarfile.REGTYPE:
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
            else:
                archive.addfile(info)
    return path


class Scratch(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name).resolve()
        self.source = self.dir / 'source'
        self.source.mkdir()
        (self.source / 'crates/usage-reader/rust-1.0.0').mkdir(parents=True)
        for name in ('LICENSE', 'THIRD-PARTY-NOTICES.txt', 'crates/usage-reader/rust-1.0.0/COPYRIGHT-library.html'):
            (self.source / name).write_text(f'text of {name}\n', encoding='utf-8')
        (self.source / 'rust-toolchain.toml').write_text('[toolchain]\nchannel = "1.0.0"\n', encoding='utf-8')
        self.binary = self.dir / 'build' / 'ob'
        self.binary.parent.mkdir()
        self.binary.write_bytes(b'candidate build')

    def staged(self, label='1.0.0', target=LINUX, data=None, under='stage'):
        binary = self.binary
        if data is not None:
            binary = self.dir / f'{label}.bin'
            binary.write_bytes(data)
        out = self.dir / under / label
        d.stage(binary, label, target, self.source, out, d.DEFAULT_EPOCH, {})
        return out


class Embedded(Scratch):
    def test_match_both_archived_inputs(self):
        packages = []
        modules = []
        for crate in ('usage-plan', 'bounded-jsonata'):
            root = self.source / crate
            (root / 'src').mkdir(parents=True)
            module = b'\0asm\x01\0\0\0' + crate.encode()
            (root / 'src/guest.wasm').write_bytes(module)
            modules.append(module)
            packages.append(dict(name=crate, manifest_path=str(root / 'Cargo.toml')))
        binary = b'prefix' + b'--'.join(modules)
        report = consumer.embedded_modules(packages, binary)
        for i, key in enumerate(('usage', 'jsonata')):
            self.assertEqual(report[key], dict(size=len(modules[i]), package=packages[i]['name'],
                                               sha256=consumer.digest(modules[i])))
            with self.assertRaisesRegex(ValueError, 'missing .* module bytes'):
                consumer.embedded_modules(packages, binary.replace(modules[i], modules[i][:-1] + b'?'))
            for invalid in ([packages[i]], packages + [packages[i]]):
                with self.assertRaisesRegex(ValueError, 'expected one'):
                    consumer.embedded_modules(invalid, binary)
        for invalid in (b'', modules[0][:8], b'not a module'):
            (self.source / packages[0]['name'] / 'src/guest.wasm').write_bytes(invalid)
            with self.assertRaisesRegex(ValueError, 'module header'):
                consumer.embedded_modules(packages, binary + invalid)


class Targets(unittest.TestCase):
    def test_four_targets_are_required_and_two_optional(self):
        required = {target for target, (_, _, needed) in d.TARGETS.items() if needed}
        self.assertEqual(required, {'aarch64-apple-darwin', 'x86_64-pc-windows-msvc',
                                    'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'})
        self.assertEqual(d.TARGETS.keys() - required, {'x86_64-apple-darwin', 'aarch64-pc-windows-msvc'})


class Headers(unittest.TestCase):
    def test_elf(self):
        head = bytearray(64)
        head[:6] = b'\x7fELF\x02\x01'
        head[18:20] = (0xB7).to_bytes(2, 'little')
        self.assertEqual(d.binary_kind(bytes(head)), ('linux', 'arm64'))

    def test_mach_o(self):
        head = b'\xcf\xfa\xed\xfe' + (0x01000007).to_bytes(4, 'little')
        self.assertEqual(d.binary_kind(head), ('macos', 'x86_64'))
        self.assertEqual(d.binary_kind(b'\xca\xfe\xba\xbe' + bytes(4)), ('macos', 'universal'))

    def test_pe(self):
        head = bytearray(256)
        head[:2] = b'MZ'
        head[0x3C:0x40] = (0x80).to_bytes(4, 'little')
        head[0x80:0x86] = b'PE\0\0' + (0xAA64).to_bytes(2, 'little')
        self.assertEqual(d.binary_kind(bytes(head)), ('windows', 'arm64'))
        head[0x80:0x84] = b'NOPE'
        with self.assertRaises(d.Failure):
            d.binary_kind(bytes(head))

    def test_other_files_are_refused(self):
        for head in (b'', b'#!/bin/sh\n', b'\x7fEL'):
            with self.assertRaises(d.Failure):
                d.binary_kind(head)

    def test_a_universal_binary_has_no_target(self):
        with self.assertRaises(d.Failure):
            d.target_of(('macos', 'universal'))
        self.assertEqual(d.target_of(('windows', 'x86_64')), WINDOWS)


class Host(unittest.TestCase):
    def test_macos_needs_positive_evidence(self):
        self.assertEqual(d.macos_arch(1, 'arm64'), 'arm64')
        self.assertEqual(d.macos_arch(1, 'x86_64'), 'arm64')
        self.assertEqual(d.macos_arch(0, 'x86_64'), 'x86_64')
        for support, machine in [(None, 'x86_64'), (None, 'arm64'), (0, 'arm64'), (0, '')]:
            self.assertEqual(d.macos_arch(support, machine), 'unknown', (support, machine))

    def test_a_blocked_macos_probe_is_unknown(self):
        # A sandbox that blocked the probe once made this host x86_64.
        with mock.patch.object(d.sys, 'platform', 'darwin'), \
                mock.patch.object(d, 'arm64_support', return_value=None), \
                mock.patch.object(d.os, 'uname', create=True, return_value=SimpleNamespace(machine='x86_64')):
            here = d.host()
        self.assertEqual(here, ('macos', 'unknown'))
        self.assertEqual(d.execution(('macos', 'x86_64'), here), 'unknown')

    @unittest.skipUnless(sys.platform == 'darwin', 'the probe reads a macOS sysctl')
    def test_the_macos_probe_gives_a_settled_answer_or_none(self):
        self.assertIn(d.arm64_support(), (0, 1, None))

    def test_an_empty_machine_is_unknown(self):
        with mock.patch.object(d.sys, 'platform', 'linux'), \
                mock.patch.object(d.os, 'uname', create=True, return_value=SimpleNamespace(machine='')):
            self.assertEqual(d.host(), ('linux', 'unknown'))


class Classification(unittest.TestCase):
    def test_execution(self):
        self.assertEqual(d.execution(('macos', 'arm64'), ('macos', 'arm64')), 'native')
        self.assertEqual(d.execution(('macos', 'x86_64'), ('macos', 'arm64')), 'emulated')
        self.assertEqual(d.execution(('windows', 'x86_64'), ('windows', 'arm64')), 'emulated')
        self.assertEqual(d.execution(('windows', 'x86_64'), ('windows', 'unknown')), 'unknown')
        self.assertEqual(d.execution(('linux', 'x86_64'), ('macos', 'x86_64')), 'untested')

    def test_only_a_native_build_run_natively_qualifies(self):
        self.assertEqual(d.verdict([], 'native', 'native'), 'qualified')
        for execution, build in [('emulated', 'native'), ('unknown', 'native'), ('native', 'cross'),
                                 ('native', 'unrecorded')]:
            self.assertEqual(d.verdict([], execution, build), 'not-qualified')
        self.assertEqual(d.verdict([], 'untested', 'native'), 'untested')
        self.assertEqual(d.verdict([{'passed': False}], 'native', 'native'), 'failed')

    def test_exit_status(self):
        self.assertEqual(d.exit_status('qualified', True), 0)
        self.assertEqual(d.exit_status('not-qualified', False), 0)
        self.assertEqual(d.exit_status('not-qualified', True), 1)
        for result in ('untested', 'failed'):
            self.assertEqual(d.exit_status(result, False), 1)

    def test_version_line(self):
        self.assertEqual(d.version_of('ob 0.2.0-alpha.1 (OpenBindings 0.2.0, revision 424df1a)\n'), '0.2.0-alpha.1')
        for line in ('ob 0.2.0\n', 'ob 0.2.0 (OpenBindings 0.2.0, revision 424df1a)\nmore\n', 'obx 1 (OpenBindings 0.2.0, revision 424df1a)'):
            self.assertIsNone(d.version_of(line))


class Staging(Scratch):
    def test_staging_is_deterministic(self):
        for target in (LINUX, WINDOWS):
            first = self.staged(target=target, under=f'first-{target}')
            again = self.staged(target=target, under=f'again-{target}')
            for name in (d.archive_name('1.0.0', target), 'provenance.json', 'SHA256SUMS'):
                self.assertEqual((first / name).read_bytes(), (again / name).read_bytes(), name)

    def test_archive_entries_carry_fixed_metadata(self):
        staged = self.staged()
        with tarfile.open(staged / d.archive_name('1.0.0', LINUX)) as archive:
            members = archive.getmembers()
        self.assertEqual([m.name for m in members], ['ob-1.0.0-' + LINUX, f'ob-1.0.0-{LINUX}/LICENSE',
                                                       f'ob-1.0.0-{LINUX}/THIRD-PARTY-NOTICES.txt',
                                                       f'ob-1.0.0-{LINUX}/COPYRIGHT-library.html', f'ob-1.0.0-{LINUX}/ob'])
        for member in members:
            self.assertEqual((member.mtime, member.uid, member.gid, member.uname), (d.DEFAULT_EPOCH, 0, 0, ''))
        staged = self.staged(target=WINDOWS, under='zip')
        with zipfile.ZipFile(staged / d.archive_name('1.0.0', WINDOWS)) as archive:
            for info in archive.infolist():
                self.assertEqual((info.date_time, info.create_system), ((1980, 1, 1, 0, 0, 0), 3))

    def test_provenance_names_the_archive_and_no_signature(self):
        staged = self.staged()
        record = json.loads((staged / 'provenance.json').read_text(encoding='utf-8'))
        self.assertEqual(record['archive']['sha256'], d.sha256(staged / d.archive_name('1.0.0', LINUX)))
        self.assertEqual(record['binary']['sha256'], d.sha256(self.binary))
        self.assertEqual(record['archive']['files'], ['LICENSE', 'THIRD-PARTY-NOTICES.txt', 'COPYRIGHT-library.html', 'ob'])

    def test_another_rust_release_needs_its_own_library_notices(self):
        (self.source / 'rust-toolchain.toml').write_text('[toolchain]\nchannel = "1.0.1"\n', encoding='utf-8')
        with self.assertRaisesRegex(FileNotFoundError, 'rust-1.0.1'):
            self.staged()

    def test_this_checkout_has_every_file_an_archive_carries(self):
        for name, data, _ in d.terms(d.ROOT):
            self.assertTrue(data, name)

    def test_a_label_that_could_name_a_path_is_refused(self):
        for label in ('../1.0.0', 'a/b', '', '-x'):
            with self.assertRaises(d.Failure):
                d.archive_name(label, LINUX)


class Checksums(Scratch):
    def test_a_listed_archive_passes(self):
        staged = self.staged()
        d.verify(staged, d.archive_name('1.0.0', LINUX))

    def test_a_changed_byte_is_refused(self):
        staged = self.staged()
        archive = staged / d.archive_name('1.0.0', LINUX)
        data = bytearray(archive.read_bytes())
        data[-1] ^= 1
        archive.write_bytes(data)
        with self.assertRaisesRegex(d.Failure, 'SHA256SUMS lists'):
            d.verify(staged, archive.name)

    def test_an_unlisted_name_is_refused(self):
        staged = self.staged()
        with self.assertRaisesRegex(d.Failure, 'lists no'):
            d.verify(staged, d.archive_name('1.0.1', LINUX))

    def test_malformed_lists_are_refused(self):
        staged = self.staged()
        sums = staged / 'SHA256SUMS'
        good = sums.read_text(encoding='utf-8')
        name = d.archive_name('1.0.0', LINUX)
        for text in ('', good.rstrip('\n'), good.upper(), good.replace('  ', ' '), good + good,
                     good.replace(name, '../' + name), 'é\n'):
            sums.write_bytes(text.encode('utf-8'))
            with self.assertRaises(d.Failure, msg=repr(text)):
                d.verify(staged, name)


class Unpacking(Scratch):
    def refused(self, archive, allowed=ALLOWED):
        destination = Path(tempfile.mkdtemp(dir=self.dir))
        with self.assertRaises(d.Failure):
            d.unpack(archive, 'ob-1', allowed, destination)
        self.assertEqual(list(destination.iterdir()), [])
        self.assertFalse((self.dir / 'evil').exists())

    def test_traversal_absolute_and_backslash_entries_are_refused(self):
        for index, name in enumerate(('ob-1/../../evil', '/ob-1/ob', 'ob-1\\ob')):
            with self.subTest(name=name):
                self.refused(tar_with(self.dir / f'{index}.tar.gz', ('ob-1/LICENSE', b'l', tarfile.REGTYPE),
                                      (name, b'x', tarfile.REGTYPE)))

    def test_links_are_refused(self):
        self.refused(tar_with(self.dir / 'a.tar.gz', ('ob-1/LICENSE', b'l', tarfile.REGTYPE),
                              ('ob-1/ob', b'', tarfile.SYMTYPE)))

    def test_extra_repeated_and_missing_entries_are_refused(self):
        cases = [
            [('ob-1/LICENSE', b'l', tarfile.REGTYPE), ('ob-1/ob', b'o', tarfile.REGTYPE), ('ob-1/extra', b'x', tarfile.REGTYPE)],
            [('ob-1/LICENSE', b'l', tarfile.REGTYPE), ('ob-1/ob', b'o', tarfile.REGTYPE), ('ob-1/ob', b'p', tarfile.REGTYPE)],
            [('ob-1/ob', b'o', tarfile.REGTYPE)],
            [('other/LICENSE', b'l', tarfile.REGTYPE), ('other/ob', b'o', tarfile.REGTYPE)],
        ]
        for index, entries in enumerate(cases):
            with self.subTest(case=index):
                self.refused(tar_with(self.dir / f'{index}.tar.gz', *entries))

    def test_a_zip_link_is_refused(self):
        archive = self.dir / 'a.zip'
        with zipfile.ZipFile(archive, 'w') as packed:
            packed.writestr('ob-1/LICENSE', b'l')
            link = zipfile.ZipInfo('ob-1/ob.exe')
            link.create_system = 3
            link.external_attr = 0o120777 << 16
            packed.writestr(link, b'elsewhere')
        self.refused(archive, {'LICENSE': 0o644, 'ob.exe': 0o755})


class Installing(Scratch):
    def test_upgrade_rollback_and_roll_forward(self):
        for target in (LINUX, WINDOWS):
            with self.subTest(target=target):
                stages = {label: self.staged(label, target, data, under=target) for label, data in
                          [('1.0.0', b'old build'), ('1.1.0', b'new build')]}
                prefix = d.fresh_prefix(self.dir / f'prefix-{target}')
                active = prefix / 'bin' / d.program(target)
                for label in stages:
                    d.install(stages[label], label, target, prefix)
                d.activate(prefix, '1.0.0', target)
                d.activate(prefix, '1.1.0', target)
                self.assertEqual(active.read_bytes(), b'new build')
                d.rollback(prefix, target)
                self.assertEqual(active.read_bytes(), b'old build')
                self.assertEqual(d.read_state(prefix), {'active': '1.0.0', 'previous': '1.1.0'})
                d.rollback(prefix, target)
                self.assertEqual(active.read_bytes(), b'new build')
                self.assertEqual(sorted(p.name for p in (prefix / 'versions').iterdir()), ['1.0.0', '1.1.0'])
                self.assertEqual(sorted(p.name for p in active.parent.iterdir()), [active.name])

    def test_rollback_needs_a_previous_version(self):
        prefix = d.fresh_prefix(self.dir / 'prefix')
        d.install(self.staged(), '1.0.0', LINUX, prefix)
        d.activate(prefix, '1.0.0', LINUX)
        with self.assertRaisesRegex(d.Failure, 'no previous'):
            d.rollback(prefix, LINUX)

    def test_a_clean_install_needs_a_new_prefix(self):
        (self.dir / 'prefix').mkdir()
        with self.assertRaises(d.Failure):
            d.fresh_prefix(self.dir / 'prefix')

    def test_an_installed_version_is_not_replaced(self):
        prefix = d.fresh_prefix(self.dir / 'prefix')
        staged = self.staged()
        d.install(staged, '1.0.0', LINUX, prefix)
        with self.assertRaisesRegex(d.Failure, 'already installed'):
            d.install(staged, '1.0.0', LINUX, prefix)

    def test_a_tampered_archive_writes_nothing(self):
        staged = self.staged()
        archive = staged / d.archive_name('1.0.0', LINUX)
        data = bytearray(archive.read_bytes())
        data[len(data) // 2] ^= 0xFF
        archive.write_bytes(data)
        prefix = d.fresh_prefix(self.dir / 'prefix')
        with self.assertRaises(d.Failure):
            d.install(staged, '1.0.0', LINUX, prefix)
        self.assertEqual(list(prefix.iterdir()), [])

    def test_activating_an_uninstalled_version_is_refused(self):
        prefix = d.fresh_prefix(self.dir / 'prefix')
        with self.assertRaisesRegex(d.Failure, 'not installed'):
            d.activate(prefix, '1.0.0', LINUX)


class Replacing(Scratch):
    """Windows refuses to replace a program that runs, and sometimes one that has just ended."""
    def setUp(self):
        super().setUp()
        self.active, self.incoming = self.dir / 'ob.exe', self.dir / '.ob.exe.new'
        self.active.write_bytes(b'old build')
        self.incoming.write_bytes(b'new build')

    def replace(self, refusals, running=(), windows=True):
        """Replace with this many refused tries, and return the result and the waits."""
        rename = mock.Mock(side_effect=[PermissionError(5, 'Access is denied')] * refusals + [None])
        with mock.patch.object(d.os, 'replace', rename), mock.patch.object(d.time, 'sleep') as sleep, \
                mock.patch.object(d, 'running_from', return_value=list(running)), \
                mock.patch.object(d, 'ON_WINDOWS', windows):
            return d.replace_program(self.incoming, self.active), [call.args[0] for call in sleep.call_args_list]

    def test_a_file_held_for_a_moment_is_tried_again_and_counted(self):
        self.assertEqual(self.replace(0), (0, []))
        self.assertEqual(self.replace(2), (2, [0.1, 0.2]))

    def test_a_running_program_fails_at_once(self):
        with self.assertRaisesRegex(d.Failure, 'still running: process 7, ob invoke'):
            self.replace(1, ['process 7, ob invoke'])

    def test_the_waits_end(self):
        with self.assertRaisesRegex(d.Failure, 'stayed locked for 6.3 s, and no process that can be seen runs it'):
            self.replace(len(d.WAITS) + 1)

    def test_other_systems_do_not_wait(self):
        with self.assertRaises(PermissionError):
            self.replace(1, windows=False)

    @unittest.skipUnless(os.name == 'nt', 'needs Windows')
    def test_windows_names_the_process_that_runs_the_program(self):
        shutil.copy2(Path(os.environ['SystemRoot'], 'System32', 'PING.EXE'), self.active)
        process = subprocess.Popen([str(self.active), '-n', '60', '127.0.0.1'], stdout=subprocess.DEVNULL)
        try:
            with self.assertRaisesRegex(d.Failure, f'still running: process {process.pid}, .*127[.]0[.]0[.]1'):
                d.replace_program(self.incoming, self.active)
        finally:
            process.kill()
            process.wait()
        d.replace_program(self.incoming, self.active)
        self.assertEqual(self.active.read_bytes(), b'new build')

    @unittest.skipUnless(os.name == 'nt', 'needs Windows')
    def test_windows_waits_for_a_file_that_no_program_runs(self):
        held = open(self.active, 'rb')
        timer = threading.Timer(0.5, held.close)
        timer.start()
        try:
            self.assertGreater(d.replace_program(self.incoming, self.active), 0)
        finally:
            timer.join()
        self.assertEqual(self.active.read_bytes(), b'new build')


class Predecessor(Scratch):
    def checked(self, action):
        checks = d.Checks()
        with mock.patch.object(d, 'run', return_value=SimpleNamespace(stdout=VERSION_LINE)), \
                contextlib.redirect_stdout(io.StringIO()):
            value = action(checks)
        return {result['check']: result['passed'] for result in checks.results}, value

    def test_a_distinct_build_for_the_target_passes(self):
        self.binary.write_bytes(ELF_X86_64 + b'candidate')
        old = self.dir / 'old'
        old.write_bytes(ELF_X86_64 + b'predecessor')
        results, version = self.checked(lambda checks: d.predecessor(checks, old, self.binary, ('linux', 'x86_64'),
                                                                     {}, self.dir))
        self.assertEqual(version, '1.0.0')
        self.assertEqual(results, {'the predecessor is built for the target': True,
                                   'the predecessor and the candidate are different builds': True})

    def test_a_copy_of_the_candidate_fails(self):
        self.binary.write_bytes(ELF_X86_64 + b'candidate')
        results, _ = self.checked(lambda checks: d.predecessor(checks, self.binary, self.binary,
                                                               ('linux', 'x86_64'), {}, self.dir))
        self.assertFalse(results['the predecessor and the candidate are different builds'])

    def test_each_step_runs_the_build_it_activated(self):
        stages = {'1.0.0+predecessor': self.staged('1.0.0+predecessor', data=b'old build'),
                  '1.0.0': self.staged('1.0.0', data=b'new build')}
        expected = {label: (d.sha256(self.dir / f'{label}.bin'), '1.0.0') for label in stages}
        results, _ = self.checked(lambda checks: d.upgrade(checks, self.dir / 'prefix', stages, expected,
                                                           LINUX, {}, self.dir))
        self.assertEqual(len(results), 5)
        self.assertTrue(all(results.values()), results)
        # The same steps with the builds swapped fail at every activation.
        swapped = dict(zip(expected, reversed(expected.values())))
        results, _ = self.checked(lambda checks: d.upgrade(checks, self.dir / 'again', stages, swapped,
                                                           LINUX, {}, self.dir))
        self.assertEqual([name for name, passed in results.items() if passed],
                         ['the upgrade keeps the predecessor installed'])


class PredecessorProvenance(Scratch):
    # The candidate's provenance, with values the predecessor's must not repeat.
    CANDIDATE = {
        'format': 'ob distribution rehearsal 1', 'published': False, 'signature': 'none', 'target': LINUX,
        'version': '1.1.0',
        'source': {'repository': 'https://example.invalid/ob', 'commit': 'c0ffee1', 'pull_request_head': 'bead123',
                   'cargo_lock_sha256': 'a' * 64},
        'build': {'mode': 'native', 'origin': 'in-tree', 'pinned': '9.9.9', 'rustc': '9.9.9'},
        'licenses': {'declared': 'Apache-2.0', 'included': ['LICENSE']},
    }

    def staged_predecessor(self, version, candidate_version):
        old = self.dir / 'old'
        old.write_bytes(b'predecessor build')
        out = self.dir / 'stage' / 'predecessor'
        label = d.stage_predecessor(old, version, candidate_version, LINUX, self.source, out, d.DEFAULT_EPOCH,
                                    self.CANDIDATE)
        d.verify(out, d.archive_name(label, LINUX))
        text = (out / 'provenance.json').read_text(encoding='utf-8')
        return label, json.loads(text), text

    def test_the_candidates_version_is_staged_under_an_alias(self):
        label, record, _ = self.staged_predecessor('1.1.0', '1.1.0')
        self.assertEqual(label, '1.1.0+predecessor')
        self.assertEqual((record['label'], record['version']), (label, '1.1.0'))

    def test_another_version_is_staged_under_its_own(self):
        label, record, text = self.staged_predecessor('1.0.0', '1.1.0')
        self.assertEqual((label, record['label'], record['version']), ('1.0.0', '1.0.0', '1.0.0'))
        self.assertNotIn('1.1.0', text)

    def test_nothing_is_taken_from_the_candidate(self):
        _, record, text = self.staged_predecessor('1.0.0', '1.1.0')
        for value in ('example.invalid', 'c0ffee1', 'bead123', 'a' * 64, '9.9.9', 'Apache-2.0', 'repository',
                      'pull_request_head', 'pinned', 'rustc', 'in-tree', 'native'):
            self.assertNotIn(value, text)
        self.assertEqual((record['role'], record['target']), ('predecessor', LINUX))
        self.assertEqual(record['source'], {'commit': 'unrecorded', 'cargo_lock_sha256': 'unrecorded'})
        self.assertEqual(record['build'], {'mode': 'unrecorded', 'origin': 'external'})
        self.assertEqual(record['licenses']['declared'], 'unrecorded')
        self.assertEqual(record['binary']['sha256'], d.sha256(self.dir / 'old'))
        self.assertNotEqual(record['binary']['sha256'], d.sha256(self.binary))


class Work(Scratch):
    def setUp(self):
        super().setUp()
        patch = mock.patch.dict(os.environ, {'OB_CONFIG_DIR': str(self.dir / 'real')})
        patch.start()
        self.addCleanup(patch.stop)

    def test_inside_the_checkout_the_binary_or_real_settings_is_refused(self):
        for work in (self.source / 'target' / 'rehearsal', self.binary.parent / 'rehearsal',
                     self.dir / 'real' / 'rehearsal', self.source):
            with self.subTest(work=work):
                with self.assertRaisesRegex(d.Failure, 'inside'):
                    d.prepare_work(work, self.source, self.binary)

    def test_real_settings_inside_a_new_work_are_refused(self):
        work = self.dir / 'outer'
        for real in (work / 'ob', self.dir / 'OUTER' / 'ob'):
            with self.subTest(real=real), mock.patch.dict(os.environ, {'OB_CONFIG_DIR': str(real)}):
                with self.assertRaisesRegex(d.Failure, 'inside --work'):
                    d.prepare_work(work, self.source, self.binary)
        self.assertFalse(work.exists())

    def test_a_case_variant_of_the_checkout_is_refused(self):
        variant = self.source.with_name(self.source.name.upper()) / 'rehearsal'
        with self.assertRaisesRegex(d.Failure, 'inside'):
            d.prepare_work(variant, self.source, self.binary)
        self.assertFalse((self.source / 'rehearsal').exists())
        self.assertFalse(variant.exists())

    def test_a_link_into_the_checkout_is_found_by_identity(self):
        link = self.dir / 'link'
        try:
            link.symlink_to(self.source, target_is_directory=True)
        except OSError:
            self.skipTest('this system cannot make a symbolic link')
        self.assertTrue(d.contains(self.source, link / 'rehearsal'))
        self.assertFalse(d.contains(self.source, self.dir / 'elsewhere'))

    def test_the_callers_ob_config_dir_is_covered_and_left_alone(self):
        real = self.dir / 'real'
        listed = d.real_settings()
        self.assertEqual(listed[0], real)
        d.prepare_work(self.dir / 'fresh', self.source, self.binary)
        self.assertFalse(real.exists())
        with mock.patch.dict(os.environ, {'OB_CONFIG_DIR': ''}):
            self.assertEqual(d.real_settings(), listed[1:])

    def test_a_directory_in_use_is_refused(self):
        used = self.dir / 'used'
        used.mkdir()
        (used / 'kept').write_text('kept', encoding='utf-8')
        with self.assertRaisesRegex(d.Failure, 'not an empty directory'):
            d.prepare_work(used, self.source, self.binary)
        self.assertEqual((used / 'kept').read_text(encoding='utf-8'), 'kept')

    def test_a_new_directory_is_made(self):
        work = d.prepare_work(self.dir / 'fresh' / 'work', self.source, self.binary)
        self.assertTrue(work.is_dir())


class Build(Scratch):
    def test_an_external_binary_is_unrecorded(self):
        record = d.build_record(self.source, LINUX, self.binary, False)
        self.assertEqual((record['mode'], record['origin']), ('unrecorded', 'external'))
        with self.assertRaisesRegex(d.Failure, 'target directory'):
            d.build_record(self.source, LINUX, self.binary, True)

    def test_an_in_tree_binary_without_built_here_is_unrecorded(self):
        binary = self.source / 'target' / LINUX / 'release' / 'ob'
        self.assertEqual(d.origin(binary, self.source), 'in-tree')
        record = d.build_record(self.source, LINUX, binary, False)
        self.assertEqual((record['mode'], record['origin'], record['pinned']), ('unrecorded', 'in-tree', '1.0.0'))


class Isolation(Scratch):
    def test_ob_config_dir_names_the_sentinels_and_homes_move(self):
        work = self.dir / 'work'
        real = {'OB_CONFIG_DIR': '/real/ob', 'OB_TEST_X': '1', 'HTTPS_PROXY': 'http://proxy',
                'all_proxy': 'http://proxy', 'APPDATA': '/real/appdata', 'HOME': '/real/home'}
        with mock.patch.dict(os.environ, real):
            env = d.isolated_env(work)
        self.assertEqual([key for key in env if key.upper().startswith('OB_')], ['OB_CONFIG_DIR'])
        self.assertEqual(Path(env['OB_CONFIG_DIR']), d.settings_dir(work))
        self.assertFalse([key for key in env if 'proxy' in key.lower()])
        for key in ('OB_CONFIG_DIR', 'HOME', 'USERPROFILE', 'XDG_CONFIG_HOME', 'APPDATA', 'LOCALAPPDATA',
                    'TMPDIR', 'TEMP', 'TMP'):
            self.assertTrue(d.within(Path(env[key]), work), key)
        roots = d.write_sentinels(work)
        self.assertEqual(roots['settings'], Path(env['OB_CONFIG_DIR']))
        self.assertTrue((roots['settings'] / 'config.json').is_file())

    def test_sentinel_changes_removals_and_additions_are_found(self):
        work = self.dir / 'work'
        roots = d.write_sentinels(work)
        self.assertEqual(json.loads(d.LEGACY_DOCUMENT)['openbindings'], '0.1.0')
        before = {name: d.snapshot(root) for name, root in roots.items()}
        (roots['settings'] / 'config.json').write_text('{}', encoding='utf-8')
        (roots['project'] / 'notes.txt').unlink()
        (roots['settings'] / 'added.json').write_text('{}', encoding='utf-8')
        self.assertEqual(d.compare(before['settings'], d.snapshot(roots['settings'])), (['config.json'], ['added.json']))
        self.assertEqual(d.compare(before['project'], d.snapshot(roots['project'])), (['notes.txt'], []))


class IndependentInstallation(unittest.TestCase):
    def test_permissions_and_contents_in_both_formats(self):
        with tempfile.TemporaryDirectory() as folder:
            for write, name in [(d.write_zip, 'ob.exe'), (d.write_tar, 'ob')]:
                for mode in [0o755, 0o644]:
                    path = Path(folder) / f'{name}-{mode}'
                    files = [(name, b'bytes', mode), ('LICENSE', b'terms', 0o644)]
                    write(path, 'top', files, d.DEFAULT_EPOCH)
                    if mode == 0o755:
                        self.assertEqual(consumer.unpack(path, 'top', name), {name: b'bytes', 'LICENSE': b'terms'})
                    else:
                        with self.assertRaisesRegex(ValueError, 'permission'):
                            consumer.unpack(path, 'top', name)
                with self.assertRaisesRegex(ValueError, 'member|directory'):
                    consumer.unpack(path, 'wrong-top', name)

    def test_probe_distinguishes_values_without_requiring_a_number_spelling(self):
        obj = {'n': 9007199254740993, 'price': 6}
        self.assertEqual(consumer.probe_value('{"price":6e0,"n":9007199254740993.0}', obj), obj)
        for bad in ('{"price":6,"n":9007199254740992.0}',
                    '{"price":6.0000000000000000001,"n":9007199254740993}',
                    '{"price":6,"n":0,"n":9007199254740993}'):
            with self.assertRaises(ValueError):
                consumer.probe_value(bad, obj)
        for bad in ('[true]', '[NaN]', '[Infinity]', '[-Infinity]'):
            with self.assertRaises(ValueError):
                consumer.probe_value(bad, [1])

    def test_literal_answer_preserves_one_exact_array(self):
        with tempfile.TemporaryDirectory() as home:
            def run(*args):
                return answer
            answer = '[9007199254740993,null,9007199254740993]'
            self.assertEqual(consumer.literal(Path(home), run), [9007199254740993, None, 9007199254740993])
            for answer in ('[9007199254740992,null,9007199254740992]', '[9007199254740993,null]',
                           '9007199254740993', '[9007199254740993,null,9007199254740993]\n[]'):
                with self.assertRaises(ValueError):
                    consumer.literal(Path(home), run)

    def test_expression_and_graph_use_reference_numbers_from_entry(self):
        with tempfile.TemporaryDirectory() as home:
            good = {'through': {'price': 6, 'n': 9007199254740993},
                    'compute': [9007199254740996, 10, 9007199254740996], 'both': [9007199254740992, 12, 9007199254740992]}
            def run(*args):
                return '' if args[0] == 'validate' else json.dumps(answers[args[2]])
            answers = good
            self.assertEqual(consumer.expressions(Path(home), run), good)
            for op in good:
                if op == 'through':
                    for wrong in ({'price': 6, 'n': 9007199254740992}, {'n': 9007199254740993}, None):
                        answers = {**good, op: wrong}
                        with self.assertRaises(ValueError):
                            consumer.expressions(Path(home), run)
                    continue
                previous = ([9007199254740995, 10, 9007199254740995] if op == 'compute'
                            else [9007199254740993, 12, 9007199254740993])
                for wrong in (previous, good[op][:-1], [good[op]], None):
                    answers = {**good, op: wrong}
                    with self.assertRaises(ValueError):
                        consumer.expressions(Path(home), run)

    def test_answer_alone_cannot_replace_receiver_evidence(self):
        with tempfile.TemporaryDirectory() as home:
            with self.assertRaisesRegex(ValueError, 'receiver'):
                consumer.invoke(Path(home), lambda *args: '9007199254740993')


class Workflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = WORKFLOW.read_text(encoding='utf-8')

    def test_only_named_pull_request_paths_and_workflow_calls_trigger_it(self):
        events = re.search(r'^on:\n((?:  .*\n)+)', self.text, re.M)[1]
        self.assertEqual(re.findall(r'^  (\w[\w-]*):', events, re.M), ['workflow_call', 'pull_request'])
        self.assertIn('    branches: [release/0.2]', events)
        self.assertIn('    paths:\n', events)
        self.assertNotIn('tags', events)

    def test_platform_check_calls_the_same_workflow_without_publishing_or_writes(self):
        text = PLATFORMS.read_text(encoding='utf-8')
        self.assertIn("    - cron: '23 */3 * * *'", text)
        self.assertIn('  workflow_dispatch:\n', text)
        self.assertIn("    if: github.ref_type == 'branch'", text)
        self.assertIn("    if: needs.select.outputs.build == 'true'", text)
        self.assertEqual(re.findall(r'uses: (.+)', text), ['./.github/workflows/distribution-check.yml'])
        self.assertEqual(re.findall(r'(?m)^ +([\w-]+): (read|write)$', text),
                         [('contents', 'read'), ('actions', 'read')])
        self.assertNotIn('secrets:', text)
        self.assertIn('event=schedule&head_sha=$GITHUB_SHA&status=success', text)

    def test_only_a_pull_request_supplies_a_head_commit(self):
        self.assertIn('HEAD_COMMIT: ${{ github.event.pull_request.head.sha }}', self.text)
        self.assertIn('if [ -n "$HEAD_COMMIT" ]; then head_args=(--head-commit "$HEAD_COMMIT"); fi', self.text)
        self.assertIn('--commit "$COMMIT" "${head_args[@]}"', self.text)

    def test_the_paths_cover_what_the_tests_read(self):
        paths = re.findall(r'(?m)^      - (\S+)$', re.search(r'(?m)^    paths:\n((?:      - .*\n)+)', self.text)[1])
        for path in (WORKFLOW, PLATFORMS, CI, ROOT / 'tools' / 'distribution.py',
                     ROOT / 'tools' / 'exercise_archive.py', Path(__file__).resolve()):
            self.assertIn(path.relative_to(ROOT).as_posix(), paths)

    def test_independent_installation_precedes_the_report(self):
        consumer_step = self.text.index('      - name: Independently install and call the archived program')
        self.assertLess(self.text.index('python -B tools/distribution.py'), consumer_step)
        self.assertLess(consumer_step, self.text.index('      - name: Keep the report'))
        body = self.text[consumer_step:self.text.index('      # Three texts')]
        self.assertIn('python -I -B tools/exercise_archive.py --binary "$binary" --target "$TARGET"', body)
        self.assertNotIn('continue-on-error:', body)
        self.assertNotIn('if:', body)

    def test_each_target_reports_its_own_result(self):
        self.assertEqual(re.findall(r'(?m)^  (\w[\w-]*):\n', self.text.split('\njobs:\n', 1)[1]), ['rehearse'])
        self.assertNotIn('needs:', self.text)

    def test_permissions_are_read_only(self):
        self.assertEqual(self.text.count('permissions:'), 1)
        self.assertRegex(self.text, r'(?m)^permissions:\n  contents: read\n\n')

    def test_only_the_three_texts_of_the_candidate_are_kept(self):
        steps = re.findall(r'(?m)^      - name: Keep the report\n((?:        .*\n)+)', self.text)
        self.assertEqual(len(steps), 1)
        self.assertIn(f'        uses: {UPLOAD}\n', steps[0])
        self.assertEqual(re.findall(r'(?m)^            (.+)$', re.search(r'path: \|\n((?:            .*\n)+)', steps[0])[1]),
                         ['${{ runner.temp }}/ob-distribution/' + name for name in
                          ('report.json', 'stage/candidate/provenance.json', 'stage/candidate/SHA256SUMS')])

    def test_no_secrets_tokens_or_other_artifacts(self):
        lowered = self.text.replace(UPLOAD, '').lower()
        for word in ('secrets.', 'github_token', 'github.token', 'id-token', 'upload', 'artifact',
                     'pull_request_target', 'workflow_dispatch', 'release:', 'publish'):
            self.assertNotIn(word, lowered)
        self.assertIn('persist-credentials: false', self.text)

    def test_actions_are_pinned_as_ci_pins_them(self):
        uses = re.findall(r'uses: (\S+ # \S+)', self.text.replace(UPLOAD, ''))
        self.assertTrue(uses)
        self.assertLessEqual(set(uses), set(re.findall(r'uses: (\S+ # \S+)', CI.read_text(encoding='utf-8'))))
        for action in uses:
            self.assertRegex(action, r'@[0-9a-f]{40} #')
        self.assertEqual(len(re.findall(r'uses: ', self.text)), len(uses) + 1)

    def test_the_predecessor_is_a_fixed_commit_checked_out_beside_the_candidate(self):
        checkouts = re.findall(r'(?m)^      - uses: actions/checkout@\S+ # \S+\n        with:\n((?:          .*\n)+)',
                               self.text)
        self.assertEqual(len(checkouts), 2)
        candidate, predecessor = (dict(re.findall(r'(?m)^          ([\w-]+): (.*)$', block)) for block in checkouts)
        self.assertEqual(candidate, {'path': 'candidate', 'persist-credentials': 'false'})
        self.assertEqual(predecessor, {'repository': 'openbindings/ob', 'ref': PREDECESSOR, 'path': 'predecessor',
                                       'fetch-tags': 'false', 'persist-credentials': 'false'})
        self.assertRegex(self.text, r'(?m)^    defaults:\n      run:\n        working-directory: candidate\n')

    def test_both_checkouts_are_confirmed_before_the_builds(self):
        step = re.search(r'(?m)^      - name: Confirm the checked out commits\n((?:        .*\n)+)', self.text)[1]
        self.assertIn('          COMMIT: ${{ github.sha }}\n', step)
        self.assertIn(f'          PREDECESSOR_COMMIT: {PREDECESSOR}\n', step)
        self.assertIn('          check . "$COMMIT"\n', step)
        self.assertIn('          check ../predecessor "$PREDECESSOR_COMMIT"\n', step)
        self.assertLess(self.text.index('Confirm the checked out commits'), self.text.index('Build the locked'))

    def test_the_predecessor_is_built_with_the_candidates_pin_and_supplied(self):
        builds = re.findall(r'(?m)^      - name: Build the locked (\w+) binary\n((?:        .*\n)+)', self.text)
        self.assertEqual([name for name, _ in builds], ['release', 'predecessor'])
        (_, release), (_, predecessor) = builds
        for body in (release, predecessor):
            self.assertIn('        timeout-minutes: 35\n', body)
        self.assertIn('        run: cargo build --locked --release --target "$TARGET"\n', release)
        self.assertIn('        working-directory: predecessor\n', predecessor)
        self.assertIn('          RUST_TOOLCHAIN: ${{ steps.rust-version.outputs.version }}\n', predecessor)
        self.assertIn("          RUSTUP_AUTO_INSTALL: '0'\n", predecessor)
        self.assertIn('        run: cargo +"$RUST_TOOLCHAIN" build --locked --release --target "$TARGET"\n',
                      predecessor)
        self.assertNotIn('predecessor/rust-toolchain.toml', self.text)
        self.assertIn('--predecessor "../predecessor/$binary"', self.text)

    def test_run_steps_take_values_from_the_environment(self):
        lines = self.text.splitlines()
        for index, line in enumerate(lines):
            match = re.match(r'(\s*)(?:- )?run:(.*)', line)
            if not match:
                continue
            body = [match[2]]
            if match[2].strip() in ('|', '>'):
                for following in lines[index + 1:]:
                    if following.strip() and len(following) - len(following.lstrip()) <= len(match[1]):
                        break
                    body.append(following)
            self.assertNotIn('${{', '\n'.join(body), line)

    def test_the_matrix_is_the_six_targets(self):
        entries = re.findall(r'- runner: (\S+)\n\s+target: (\S+)\n\s+required: (true|false)\n', self.text)
        self.assertEqual({target: (runner, required == 'true') for runner, target, required in entries},
                         {target: (RUNNERS[target], d.TARGETS[target][2]) for target in d.TARGETS})
        self.assertEqual(len(entries), len(d.TARGETS))
        self.assertIn('fail-fast: false', self.text)
        self.assertIn('continue-on-error: ${{ !matrix.required }}', self.text)
        self.assertIn('--require-native', self.text)


class Scope(unittest.TestCase):
    def test_the_tool_has_no_network_or_publishing_path(self):
        text = (ROOT / 'tools' / 'distribution.py').read_text(encoding='utf-8')
        self.assertFalse(re.findall(r'(?m)^\s*(?:import|from)\s+(?:urllib|http|socket|ssl|ftplib|smtplib)\b', text))
        for command in ('cargo publish', 'npm publish', 'git push', 'git tag', 'gh release'):
            self.assertNotIn(command, text)


if __name__ == '__main__':
    unittest.main()
