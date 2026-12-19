"""Qualify the move from the ob v0.1.0 release to a local ob 0.2 build.

The tool reads the pinned 0.1.0 archive given with --archive and checks its
SHA-256 before anything parses it. With --verify-only it stops there. It
reads the archive's root ob or ob.exe into memory, installs it and the
--binary build under --work and runs both with a fresh home and
OB_CONFIG_DIR. 0.1.0 makes a project, the preview refuses it unchanged and
makes its own, and a rollback to 0.1.0 uses the first project again. It
downloads and publishes nothing. See docs/legacy-transition.md.
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import stat
import subprocess
import sys
import tarfile
import zipfile
import zlib

TOOLS = str(Path(__file__).resolve().parent)
if TOOLS not in sys.path:
    # python3 -I leaves the script's directory off sys.path.
    sys.path.insert(0, TOOLS)
import distribution as d  # noqa: E402

LEGACY_VERSION = '0.1.0'
PREVIEW = 'preview'
# The ob v0.1.0 release archive of each target and its SHA-256, as
# legacy-checksums.txt lists them. ob 0.1.0 had no aarch64-pc-windows-msvc
# release, so that target has no pin.
LEGACY = {
    'aarch64-apple-darwin': ('ob_0.1.0_darwin_arm64.tar.gz',
                             'ad83f835f66ecee16ba193e6cdb704b82ad73971bb91fe4586bc459da6666ec9'),
    'x86_64-apple-darwin': ('ob_0.1.0_darwin_amd64.tar.gz',
                            '069d747eeac4000918a908c033dd956fd565a030a4942b1ab364ccf032ad15ed'),
    'x86_64-pc-windows-msvc': ('ob_0.1.0_windows_amd64.zip',
                               '260e25cba79cc523df43a7eac643ccba2a471352957f6104ea2dd7052d54470b'),
    'x86_64-unknown-linux-gnu': ('ob_0.1.0_linux_amd64.tar.gz',
                                 'f78cd5b5420603770f4505cf77a37d57c4491964a08ff4034642d01eba7fb313'),
    'aarch64-unknown-linux-gnu': ('ob_0.1.0_linux_arm64.tar.gz',
                                  'c7d441be6a5d527acd084dfd761eb82cad8160ad4d71d3d265c3b497afd641a1'),
}
ARCHIVE_LIMIT = 64 << 20
BINARY_LIMIT = 256 << 20
ENTRY_LIMIT = 1000
OUTPUT_LIMIT = 4000
UNSUPPORTED_EXIT = 3
UNSUPPORTED_CODE = 'ERR_UNSUPPORTED_VERSION'
VALIDATE_LEGACY = ['validate', 'old.json', '--strict', '--skip-roles']
# Discard port on loopback, so proxy-aware clients fail fast and stay local.
CLOSED_PROXY = 'http://127.0.0.1:9'
# Synthetic markers. They are not real secrets or settings.
SYNTHETIC_CREDENTIAL = 'obq-synthetic-credential-7f3a91c2e64b'
SYNTHETIC_SETTING = 'obq-synthetic-setting-5d20e4b8a1c7'
API_SPEC = {
    'openapi': '3.0.3',
    'info': {'title': 'Stock API', 'version': '1.0.0'},
    'servers': [{'url': 'http://127.0.0.1:1'}],
    'paths': {'/stock': {'get': {'operationId': 'getStock', 'responses': {'200': {'description': 'OK'}}}}},
}
LIMITS = [
    'The pins come from legacy-checksums.txt. No signature is verified.',
    'ob 0.1 has no --version. Its identity rests on the archive pin and the SHA-256 of the installed copy.',
    'The settings and credential markers and the OpenAPI input are synthetic. ob 0.1 init and create make the '
    '0.1 project from them.',
    'No command that reads or stores credentials runs, so the keychain and the credential store go unexercised.',
    'Child processes are not sandboxed. Writes outside --work, network calls and keychain calls that ob makes '
    'on its own go undetected.',
    'Network access is not blocked. Proxy variables name a closed loopback port, and the OpenAPI server is '
    'loopback.',
    'Snapshots compare entry types, file modes and SHA-256. Timestamps and extended attributes are ignored.',
    'Each command has 60 seconds to finish.',
    'On Linux, a process under user-mode emulation reports the emulated architecture as native.',
    'On macOS, a kernel without the hw.optional.arm64 key counts as x86_64.',
]


class Stop(Exception):
    """A check failed that later steps depend on."""


def read_regular(path, limit, flag):
    """The bytes of path, read once, when it is a regular file of at most
    limit bytes. Links and special files are refused."""
    if not stat.S_ISREG(os.lstat(path).st_mode):
        raise d.Failure(f'{flag} {path} is not a regular file')
    flags = os.O_RDONLY | getattr(os, 'O_BINARY', 0) | getattr(os, 'O_NOFOLLOW', 0) | getattr(os, 'O_NONBLOCK', 0)
    with os.fdopen(os.open(path, flags), 'rb') as file:
        if not stat.S_ISREG(os.fstat(file.fileno()).st_mode):
            raise d.Failure(f'{flag} {path} is not a regular file')
        data = file.read(limit + 1)
    if len(data) > limit:
        raise d.Failure(f'{flag} {path} is larger than {limit} bytes')
    return data


def write_new(path, data, mode=0o600):
    path.parent.mkdir(parents=True, exist_ok=True)
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, 'O_BINARY', 0) | getattr(os, 'O_NOFOLLOW', 0)
    with os.fdopen(os.open(path, flags, mode), 'wb') as file:
        file.write(data)


def verified(data, name, pinned):
    """data, once its SHA-256 is the pinned one."""
    found = hashlib.sha256(data).hexdigest()
    if found != pinned:
        raise d.Failure(f'{name} has SHA-256 {found}, and the pin is {pinned}')
    return data


def legacy_archive(path, target):
    """The bytes of the 0.1.0 archive for target, verified before anything
    reads them as an archive."""
    name, pinned = LEGACY[target]
    if path.name != name:
        raise d.Failure(f'--archive is {path.name}, and {target} needs {name}')
    return verified(read_regular(path, ARCHIVE_LIMIT, '--archive'), name, pinned)


def bounded(entries, name):
    for index, entry in enumerate(entries):
        if index == ENTRY_LIMIT:
            raise d.Failure(f'{name} holds more than {ENTRY_LIMIT} entries')
        yield entry


def payload(data, name, program):
    """The one regular file named program at the root of the verified
    archive data, read into memory. Any other entry whose last component is
    program in any case makes the name ambiguous. No other entry is read."""
    claims = []

    def consider(entry, regular, size, read):
        if PurePosixPath(entry.replace('\\', '/')).name.casefold() == program.casefold():
            claims.append((entry, regular, size, read))

    try:
        if name.endswith('.zip'):
            with zipfile.ZipFile(io.BytesIO(data)) as packed:
                for info in bounded(packed.infolist(), name):
                    kind = info.external_attr >> 16 & 0o170000
                    consider(info.filename, not info.is_dir() and kind in (0, 0o100000) and not info.flag_bits & 1,
                             info.file_size, lambda info=info: packed.open(info).read(BINARY_LIMIT + 1))
                return chosen(claims, name, program)
        with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as packed:
            for member in bounded(packed, name):
                consider(member.name, member.type in (tarfile.REGTYPE, tarfile.AREGTYPE), member.size,
                         lambda member=member: packed.extractfile(member).read(BINARY_LIMIT + 1))
            return chosen(claims, name, program)
    except (tarfile.TarError, zipfile.BadZipFile, zipfile.LargeZipFile, NotImplementedError, EOFError,
            zlib.error, OSError) as error:
        raise d.Failure(f'{name} cannot be read: {error}') from None


def chosen(claims, name, program):
    if len(claims) != 1:
        raise d.Failure(f'{name} holds {len(claims)} entries named {program}, and exactly one is needed')
    entry, regular, size, read = claims[0]
    if entry != program or not regular:
        raise d.Failure(f'{name} holds {entry!r}, which is no regular file {program} at the root')
    if size > BINARY_LIMIT:
        raise d.Failure(f'{name} holds a {program} larger than {BINARY_LIMIT} bytes')
    body = read()
    if len(body) != size:
        raise d.Failure(f'{name} holds a {program} whose size differs from its entry')
    return body


def check_kind(data, target, what):
    """The operating system and architecture data's header names, which
    must be the target's."""
    kind = d.binary_kind(data[:4096])
    system, arch, _ = d.TARGETS[target]
    if kind != (system, arch):
        raise d.Failure(f'{what} is a {kind[0]} {kind[1]} binary, and {target} needs {system} {arch}')
    return kind


def prepare_work(work, archive, binary):
    """A new or empty --work apart from the archive's directory and from
    everything distribution.prepare_work keeps it apart from."""
    work, folder = work.resolve(), archive.parent.resolve()
    if d.within(work, folder) or d.within(folder, work):
        raise d.Failure(f'--work {work} overlaps the archive\'s directory {folder}. Give a directory apart from it')
    return d.prepare_work(work, d.ROOT, binary.resolve())


def snapshot(root):
    """Each entry under root by relative path, with its type, and the mode
    and SHA-256 of each regular file."""
    found = {}
    for path in sorted(root.rglob('*')):
        name = path.relative_to(root).as_posix()
        if path.is_symlink():
            found[name] = f'link {os.readlink(path)}'
        elif path.is_dir():
            found[name] = 'dir'
        elif path.is_file():
            found[name] = f'file {stat.S_IMODE(path.stat().st_mode):o} {d.sha256(path)}'
        else:
            found[name] = 'other'
    return found


class Transition:
    """0.1.0, the preview and 0.1.0 again, run from one install prefix in work."""

    def __init__(self, work, target, old, new):
        self.work, self.target = work, target
        self.home, self.config, self.tmp = work / 'home', work / 'config', work / 'tmp'
        self.project, self.own = work / 'projects' / 'legacy', work / 'projects' / 'preview'
        self.prefix = work / 'install'
        self.exe = self.prefix / 'bin' / d.program(target)
        self.builds = {LEGACY_VERSION: old, PREVIEW: new}
        self.digests = {label: hashlib.sha256(data).hexdigest() for label, data in self.builds.items()}
        self.scopes = [('legacy project', self.project, True), ('OB_CONFIG_DIR', self.config, False),
                       ('home', self.home, False)]
        self.checks = d.Checks()
        self.active = self.baseline = self.first = self.version = None
        self.runs, self.notes, self.leaks = [], [], []

    def env(self):
        """A new environment whose paths all lie in work. PATH holds the
        install's bin alone."""
        home = self.home
        env = {
            'PATH': str(self.exe.parent), 'OB_CONFIG_DIR': str(self.config),
            'HOME': str(home), 'USERPROFILE': str(home),
            'XDG_CONFIG_HOME': str(home / '.config'), 'XDG_CACHE_HOME': str(home / '.cache'),
            'XDG_DATA_HOME': str(home / '.local' / 'share'), 'XDG_STATE_HOME': str(home / '.local' / 'state'),
            'APPDATA': str(home / 'AppData' / 'Roaming'), 'LOCALAPPDATA': str(home / 'AppData' / 'Local'),
            'TMPDIR': str(self.tmp), 'TEMP': str(self.tmp), 'TMP': str(self.tmp),
            'USER': 'obq', 'LOGNAME': 'obq', 'USERNAME': 'obq',
            'LANG': 'C', 'LC_ALL': 'C', 'TERM': 'dumb', 'NO_COLOR': '1',
        }
        for name in ('HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY'):
            env[name] = env[name.lower()] = CLOSED_PROXY
        # Windows needs these to start a process. They name system folders.
        env.update({key: os.environ[key] for key in ('SYSTEMROOT', 'WINDIR') if key in os.environ})
        return env

    def need(self, name, passed, detail=''):
        if not self.checks.record(name, passed, detail):
            raise Stop(name)

    def ob(self, cwd, *args):
        """Run the install's bin by its absolute path and return the exit
        status, stdout and stderr."""
        shown = ' '.join(['ob', *args])
        if d.sha256(self.exe) != self.digests[self.active]:
            self.need(f'[{self.active}] bin still runs {self.active} before {shown}', False)
        try:
            result = d.run(self.exe, list(args), self.env(), cwd)
        except subprocess.TimeoutExpired:
            self.need(f'[{self.active}] {shown} finishes in time', False)
        if SYNTHETIC_CREDENTIAL in result.stdout + result.stderr:
            self.leaks.append(shown)
        self.runs.append({'build': self.active, 'cwd': cwd.relative_to(self.work).as_posix(), 'argv': ['ob', *args],
                          'exit': result.returncode, 'stdout': result.stdout[:OUTPUT_LIMIT],
                          'stderr': result.stderr[:OUTPUT_LIMIT]})
        return result.returncode, result.stdout, result.stderr

    def expect(self, cwd, args, status=0, reports=()):
        code, out, err = self.ob(cwd, *args)
        said = out + err
        missing = [text for text in reports if text not in said]
        name = f'[{self.active}] ob {" ".join(args)} exits {status}' + (
            f' and reports {", ".join(reports)}' if reports else '')
        self.need(name, code == status and not missing, f'exit {code}' + ''.join(f', no {text}' for text in missing))
        return said

    def switch(self, step, label, action):
        action()
        self.active = label
        self.need(f'after {step}, bin runs {label}',
                  d.read_state(self.prefix).get('active') == label and d.sha256(self.exe) == self.digests[label])

    def identify(self, when):
        """ob 0.1 has no --version. The pinned digest identifies it, and
        --help shows that it starts."""
        said = self.expect(self.project, ['--help'])
        self.need(f'[{LEGACY_VERSION}] ob --help {when} mentions init', 'init' in said or 'Initialize' in said)

    def integrity(self, when, fatal=True):
        """The legacy project must be as the snapshot found it. In
        OB_CONFIG_DIR and home, added entries are noted at the end."""
        for name, root, strict in self.scopes:
            changed, added = d.compare(self.baseline[name], snapshot(root))
            problems = changed + added if strict else changed
            (self.need if fatal else self.checks.record)(
                f'the {name} matches the {LEGACY_VERSION} snapshot {when}', not problems, ', '.join(problems))
            if added and not strict and not fatal:
                self.notes.append(f'ob added to the {name}: {", ".join(added)}')

    def setup(self):
        home = self.home
        for path in (home / '.config', home / '.cache', home / '.local' / 'share', home / '.local' / 'state',
                     home / 'AppData' / 'Roaming', home / 'AppData' / 'Local', self.config, self.tmp,
                     self.project, self.own):
            path.mkdir(parents=True)
        for label, data in self.builds.items():
            path = self.prefix / 'versions' / label / self.exe.name
            write_new(path, data, 0o755)
            self.need(f'{label} is installed with its SHA-256', d.sha256(path) == self.digests[label])
        for path, content in [(self.config / 'obq-settings.marker.json', {'setting': SYNTHETIC_SETTING}),
                              (self.config / 'obq-credentials.marker.json', {'token': SYNTHETIC_CREDENTIAL}),
                              (home / '.obq-credentials.marker.json', {'token': SYNTHETIC_CREDENTIAL})]:
            write_new(path, (json.dumps({'synthetic': True, **content}, indent=2, sort_keys=True) + '\n').encode())
        for project in (self.project, self.own):
            write_new(project / 'api.json', (json.dumps(API_SPEC, indent=2) + '\n').encode())

    def legacy_project(self):
        self.switch(f'installing {LEGACY_VERSION}', LEGACY_VERSION,
                    lambda: d.activate(self.prefix, LEGACY_VERSION, self.target))
        self.identify('on the first run')
        self.expect(self.project, ['init'])
        self.expect(self.project, ['create', 'api.json', '-o', 'old.json'])
        self.need(f'[{LEGACY_VERSION}] ob create wrote old.json', (self.project / 'old.json').is_file())
        self.first = self.expect(self.project, VALIDATE_LEGACY, reports=(LEGACY_VERSION,))
        self.baseline = {name: snapshot(root) for name, root, _ in self.scopes}

    def preview(self):
        self.switch('the upgrade', PREVIEW, lambda: d.activate(self.prefix, PREVIEW, self.target))
        code, out, _ = self.ob(self.own, '--version')
        self.version = d.version_of(out)
        self.need(f'[{PREVIEW}] ob --version names a 0.2 version',
                  code == 0 and (self.version or '').startswith('0.2.'), self.version or f'exit {code}')
        self.expect(self.project, ['validate', 'old.json'], UNSUPPORTED_EXIT, (UNSUPPORTED_CODE,))
        self.expect(self.project, ['fmt', 'old.json'], UNSUPPORTED_EXIT)
        self.integrity('after the refusals')
        self.expect(self.own, ['init', 'new.json', '--name', 'Stock'])
        self.need(f'[{PREVIEW}] ob init wrote new.json', (self.own / 'new.json').is_file())
        self.expect(self.own, ['source', 'add', 'new.json', 'api', '--from', 'api.json'])
        self.expect(self.own, ['source', 'pull', 'new.json', 'api'])
        self.expect(self.own, ['validate', 'new.json'])
        said = self.expect(self.own, ['show', 'new.json'])
        self.notes.append(f'ob show new.json {"names" if "getStock" in said else "does not name"} getStock')
        self.integrity('after the preview project')

    def rollback(self):
        self.switch('the rollback', LEGACY_VERSION, lambda: d.rollback(self.prefix, self.target))
        self.identify('after the rollback')
        said = self.expect(self.project, VALIDATE_LEGACY, reports=(LEGACY_VERSION,))
        self.notes.append(f'ob validate after the rollback {"matches" if said == self.first else "differs from"} '
                          'the first run')

    def run(self):
        """Run every step and return why the run stopped early, or None."""
        stopped = None
        try:
            self.setup()
            self.legacy_project()
            self.preview()
            self.rollback()
        except Stop as error:
            stopped = f'stopped after the failed check {error}'
        except (d.Failure, OSError, subprocess.SubprocessError) as error:
            stopped = f'stopped on {error}'
            self.checks.record('the run completes', False, str(error))
        if self.baseline is not None:
            try:
                self.integrity('at the end', fatal=False)
                for label, digest in self.digests.items():
                    path = self.prefix / 'versions' / label / self.exe.name
                    self.checks.record(f'the installed {label} is unchanged at the end',
                                       path.is_file() and d.sha256(path) == digest)
            except OSError as error:
                self.checks.record('the final checks complete', False, str(error))
        self.checks.record('no output holds the synthetic credential', not self.leaks, ', '.join(self.leaks))
        return stopped


def verdict(failed, mode):
    if failed:
        return 'failed'
    if mode == 'untested':
        return 'untested'
    return 'qualified' if mode == 'native' else 'not-qualified'


def unavailable(target):
    print(f'unavailable | {target} | ob {LEGACY_VERSION} had no release for this target, '
          'and no other archive stands in for it')
    return 2


def qualify(args):
    if args.target and args.target not in LEGACY:
        return unavailable(args.target)
    binary, archive = Path(os.path.abspath(args.binary)), Path(os.path.abspath(args.archive))
    new = read_regular(binary, BINARY_LIMIT, '--binary')
    target = args.target or d.target_of(d.binary_kind(new[:4096]))
    if target not in LEGACY:
        return unavailable(target)
    kind = check_kind(new, target, '--binary')
    name, pinned = LEGACY[target]
    data = legacy_archive(archive, target)
    program = d.program(target)
    old = payload(data, name, program)
    check_kind(old, target, f'{program} in {name}')
    if old == new:
        raise d.Failure(f'--binary is the {LEGACY_VERSION} binary itself')
    work = prepare_work(Path(args.work), archive, binary)
    here = d.host()
    mode = d.execution(kind, here)
    print(f'target {target}, runner {here[0]} {here[1]}, execution {mode}', flush=True)
    transition = Transition(work, target, old, new)
    flipped = bytearray(data)
    flipped[len(flipped) // 2] ^= 0xFF
    transition.checks.refused('a one-byte change to the archive is refused',
                              lambda: verified(bytes(flipped), name, pinned))
    stopped = None
    if mode == 'untested':
        transition.notes.append(f'this runner cannot run {kind[0]} binaries, so no command ran')
    else:
        stopped = transition.run()
    try:
        unchanged = d.sha256(archive) == pinned and d.sha256(binary) == transition.digests[PREVIEW]
    except OSError:
        unchanged = False
    transition.checks.record('--archive and --binary are unchanged', unchanged)
    result = verdict(transition.checks.failed, mode)
    report = {
        'target': target,
        'runner': {'os': here[0], 'arch': here[1]},
        'execution': mode,
        'archive': {'path': str(archive), 'name': name, 'sha256': pinned},
        'legacy': {'version': LEGACY_VERSION, 'program': program, 'sha256': transition.digests[LEGACY_VERSION]},
        'binary': {'path': str(binary), 'sha256': transition.digests[PREVIEW], 'version': transition.version},
        'checks': transition.checks.results,
        'notes': transition.notes,
        'runs': transition.runs,
        'stopped': stopped,
        'limits': LIMITS,
        'verdict': result,
    }
    write_new(work / 'report.json', (json.dumps(report, indent=2, sort_keys=True) + '\n').encode())
    for note in transition.notes:
        print(f'note | {note}')
    print(f'{result} | {target} | execution {mode} | {work / "report.json"}')
    return 0 if result == 'qualified' else 1


def verify_only(args):
    """Check --archive against the pin of --target. Nothing parses it."""
    if args.target not in LEGACY:
        return unavailable(args.target)
    name, pinned = LEGACY[args.target]
    legacy_archive(Path(os.path.abspath(args.archive)), args.target)
    print(f'verified | {args.target} | {name} | SHA-256 {pinned}')
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--archive', type=Path, required=True, help='the local ob v0.1.0 release archive for the target')
    parser.add_argument('--binary', type=Path, help='the new ob or ob.exe, required unless --verify-only is given')
    parser.add_argument('--target', choices=sorted(d.TARGETS),
                        help='the target triple, inferred from --binary when omitted. '
                             'aarch64-pc-windows-msvc is unavailable')
    parser.add_argument('--work', type=Path,
                        help='a new or empty directory apart from the checkout and the inputs\' directories, '
                             'required unless --verify-only is given')
    parser.add_argument('--verify-only', action='store_true',
                        help='check --archive against the pin of --target and stop before anything parses it')
    args = parser.parse_args(argv)
    if args.verify_only and (not args.target or args.binary or args.work):
        parser.error('--verify-only needs --target and takes no --binary or --work')
    if not args.verify_only and not (args.binary and args.work):
        parser.error('--binary and --work are required unless --verify-only is given')
    try:
        return verify_only(args) if args.verify_only else qualify(args)
    except (d.Failure, OSError) as error:
        print(f'error: {error}', file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())
