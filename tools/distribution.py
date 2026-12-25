"""Rehearse distribution of a locally built ob binary inside one directory.

The rehearsal stages a deterministic archive with SHA256SUMS and a provenance
record, then installs, upgrades and rolls back under --work, with OB_CONFIG_DIR
naming a folder of sentinel 0.1 settings beside a sentinel 0.1 project. It
signs nothing and has no network or publishing code. See docs/distribution.md.
"""
import argparse
import errno
import gzip
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import zipfile
import zlib

ROOT = Path(__file__).resolve().parents[1]

# Operating system, architecture, and whether readiness requires the target.
TARGETS = {
    'aarch64-apple-darwin': ('macos', 'arm64', True),
    'x86_64-apple-darwin': ('macos', 'x86_64', False),
    'x86_64-pc-windows-msvc': ('windows', 'x86_64', True),
    'aarch64-pc-windows-msvc': ('windows', 'arm64', False),
    'x86_64-unknown-linux-gnu': ('linux', 'x86_64', True),
    'aarch64-unknown-linux-gnu': ('linux', 'arm64', True),
}
# 1980-01-01T00:00:00Z, the earliest time a zip entry can hold.
DEFAULT_EPOCH = 315532800
ELF_MACHINES = {0x3E: 'x86_64', 0xB7: 'arm64'}
MACHO_CPUS = {0x01000007: 'x86_64', 0x0100000C: 'arm64'}
PE_MACHINES = {0x8664: 'x86_64', 0xAA64: 'arm64'}
ARCHES = {'x86_64': 'x86_64', 'amd64': 'x86_64', 'x64': 'x86_64', 'arm64': 'arm64', 'aarch64': 'arm64'}
# What every archive carries beside the program: ob's license, the notices of its
# dependencies, and those of the standard library of the pinned Rust release.
TERMS = ('LICENSE', 'THIRD-PARTY-NOTICES.txt', 'COPYRIGHT-library.html')
# Windows can refuse for a moment to replace a program that has just ended. Seconds between tries.
WAITS = (0.1, 0.2, 0.4, 0.8, 1.6, 3.2)
ON_WINDOWS = os.name == 'nt'
LABEL = re.compile(r'[A-Za-z0-9][A-Za-z0-9._+-]*')
SUM_LINE = re.compile(r'([0-9a-f]{64})  ([A-Za-z0-9][A-Za-z0-9._+-]*)')
COMMIT = re.compile(r'[0-9a-f]{7,40}')

# Synthetic 0.1 files. The Go 0.1 release wrote none of them.
LEGACY_DOCUMENT = '{\n  "openbindings": "0.1.0",\n  "operations": {\n    "ping": {}\n  }\n}\n'
SENTINELS = {
    ('settings', 'config.json'): '{"sentinel": "0.1 settings"}\n',
    ('settings', 'contexts', 'sentinel.json'): '{"sentinel": "stored context, not a credential"}\n',
    ('project', 'legacy.obi.json'): LEGACY_DOCUMENT,
    ('project', 'notes.txt'): 'sentinel project file\n',
}
LIMITS = [
    'Nothing is signed, and no signature is verified.',
    'THIRD-PARTY-NOTICES.txt leaves out notices found only in source comments.',
    'The 0.1 document, settings and project are synthetic sentinels. The Go 0.1 release wrote none of them.',
    'Without --predecessor, the upgrade replaces the build with a copy of itself under another label.',
    'A predecessor\'s source, lock file, declared license and build are unrecorded, and its archive carries the '
    'candidate checkout\'s license files. Its provenance names the version it prints and its SHA-256, which alone tells '
    'it from a candidate of the same version.',
    'Upgrade and rollback exercise only this tool\'s own staging layout, the <version>+predecessor alias included. '
    'No release channel, no replacement of a binary in use and no system compatibility is tested.',
    'No command that reads or stores context runs, so the keychain and the file store go unexercised.',
    'Commands run with OB_CONFIG_DIR, the home, XDG, AppData and temporary variables inside --work. '
    'A location those variables do not govern is not redirected.',
    'The sentinel check compares the sentinel settings and project alone. Real settings are not read.',
    'Network access is not blocked. Proxy variables are removed from the environment.',
    'On Linux, a process under user-mode emulation reports the emulated architecture as native.',
    'On macOS, a kernel without the hw.optional.arm64 key counts as x86_64.',
    '--built-here records the caller\'s statement of the build command. The binary itself does not prove it.',
    'rustc -vV runs on the runner at rehearsal time, and the build record names that toolchain.',
    'Archive bytes are reproducible on one host. Another zlib can compress differently.',
]


class Failure(Exception):
    """A check refused what it was given."""


class Checks:
    def __init__(self):
        self.results = []

    def record(self, name, passed, detail=''):
        self.results.append({'check': name, 'passed': bool(passed), 'detail': detail})
        print(f"{'PASS' if passed else 'FAIL'} | {name}" + (f' | {detail}' if detail else ''), flush=True)
        return passed

    def refused(self, name, action):
        """Record whether action raised Failure, as a negative check expects."""
        try:
            action()
        except Failure as error:
            return self.record(name, True, str(error))
        return self.record(name, False, 'it was accepted')

    @property
    def failed(self):
        return [result for result in self.results if not result['passed']]


def sha256(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as file:
        for block in iter(lambda: file.read(1 << 20), b''):
            digest.update(block)
    return digest.hexdigest()


def within(path, root):
    return path == root or root in path.parents


def contains(root, path):
    """Whether path is root or lies under it. Names compare without case,
    and each existing directory along path compares with root by file
    identity, so neither a case difference nor a link hides one inside the
    other."""
    if [part.casefold() for part in path.parts[:len(root.parts)]] == [part.casefold() for part in root.parts]:
        return True
    try:
        identity = root.stat()
    except OSError:
        return False
    for ancestor in (path, *path.parents):
        try:
            if os.path.samestat(ancestor.stat(), identity):
                return True
        except OSError:
            continue
    return False


def program(target):
    return 'ob.exe' if TARGETS[target][0] == 'windows' else 'ob'


def archive_name(label, target):
    if not LABEL.fullmatch(label):
        raise Failure(f'{label!r} cannot name an archive')
    return f'ob-{label}-{target}' + ('.zip' if TARGETS[target][0] == 'windows' else '.tar.gz')


def binary_kind(head):
    """The operating system and architecture an executable's header names."""
    if head[:4] == b'\x7fELF' and len(head) >= 20:
        order = 'little' if head[5] == 1 else 'big'
        machine = int.from_bytes(head[18:20], order)
        return 'linux', ELF_MACHINES.get(machine, f'ELF machine {machine:#x}')
    if head[:4] == b'\xcf\xfa\xed\xfe' and len(head) >= 8:
        cpu = int.from_bytes(head[4:8], 'little')
        return 'macos', MACHO_CPUS.get(cpu, f'Mach-O CPU {cpu:#x}')
    if head[:4] == b'\xca\xfe\xba\xbe':
        return 'macos', 'universal'
    if head[:2] == b'MZ' and len(head) >= 0x40:
        offset = int.from_bytes(head[0x3C:0x40], 'little')
        if head[offset:offset + 4] == b'PE\0\0' and len(head) >= offset + 6:
            machine = int.from_bytes(head[offset + 4:offset + 6], 'little')
            return 'windows', PE_MACHINES.get(machine, f'PE machine {machine:#x}')
    raise Failure('the file is not an ELF, Mach-O or PE executable')


def target_of(kind):
    for target, (system, arch, _) in TARGETS.items():
        if (system, arch) == kind:
            return target
    raise Failure(f'no target here builds {kind[0]} {kind[1]} binaries')


def host():
    """This machine's operating system and native architecture, whatever
    architecture this Python runs as. The architecture is unknown when no
    probe gives positive evidence of it."""
    if sys.platform == 'darwin':
        return 'macos', macos_arch(arm64_support(), os.uname().machine)
    if sys.platform == 'win32':
        return 'windows', windows_native_arch()
    machine = os.uname().machine if hasattr(os, 'uname') else platform.machine()
    system = 'linux' if sys.platform.startswith('linux') else sys.platform
    return system, ARCHES.get(machine.lower(), machine or 'unknown')


def arm64_support():
    """hw.optional.arm64 as 1 or 0, 0 when the kernel lacks the key, or None
    when it cannot be read. Apple silicon reports 1 to a translated process
    as well."""
    import ctypes
    try:
        sysctlbyname = ctypes.CDLL(None, use_errno=True).sysctlbyname
    except (OSError, AttributeError):
        return None
    sysctlbyname.argtypes = [ctypes.c_char_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_size_t),
                             ctypes.c_void_p, ctypes.c_size_t]
    sysctlbyname.restype = ctypes.c_int
    value = ctypes.c_int(0)
    size = ctypes.c_size_t(ctypes.sizeof(value))
    if sysctlbyname(b'hw.optional.arm64', ctypes.byref(value), ctypes.byref(size), None, 0) == 0:
        return value.value if value.value in (0, 1) else None
    return 0 if ctypes.get_errno() == errno.ENOENT else None


def macos_arch(support, machine):
    """arm64 when hw.optional.arm64 is 1, x86_64 when it is 0 and this
    process runs as x86_64, and unknown otherwise."""
    if support == 1:
        return 'arm64'
    if support == 0 and ARCHES.get(machine.lower()) == 'x86_64':
        return 'x86_64'
    return 'unknown'


def windows_native_arch():
    """The native architecture IsWow64Process2 reports, or unknown."""
    import ctypes
    from ctypes import wintypes
    try:
        kernel32 = ctypes.WinDLL('kernel32')
        probe = kernel32.IsWow64Process2
    except (OSError, AttributeError):
        return 'unknown'
    kernel32.GetCurrentProcess.restype = wintypes.HANDLE
    probe.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.USHORT), ctypes.POINTER(wintypes.USHORT)]
    probe.restype = wintypes.BOOL
    process, native = wintypes.USHORT(), wintypes.USHORT()
    if not probe(kernel32.GetCurrentProcess(), ctypes.byref(process), ctypes.byref(native)):
        return 'unknown'
    return PE_MACHINES.get(native.value, f'PE machine {native.value:#x}')


def execution(kind, here):
    """How this host runs a binary of kind: native, emulated, unknown where
    the host's architecture is, or untested where its operating system
    differs."""
    if kind[0] != here[0]:
        return 'untested'
    if here[1] == 'unknown':
        return 'unknown'
    return 'native' if kind[1] == here[1] else 'emulated'


def verdict(failed, execution, build):
    if failed:
        return 'failed'
    if execution == 'untested':
        return 'untested'
    if execution == 'native' and build == 'native':
        return 'qualified'
    return 'not-qualified'


def exit_status(result, require_native):
    if result == 'qualified' or (result == 'not-qualified' and not require_native):
        return 0
    return 1


def origin(binary, source):
    """in-tree for a binary under the checkout's target directory, and
    external for any other."""
    return 'in-tree' if within(binary, source / 'target') else 'external'


def build_record(source, target, binary, built_here):
    """How the binary was built, as far as this checkout and the toolchain
    on this runner can tell."""
    pinned = pinned_rust(source)
    where = origin(binary, source)
    if not built_here:
        return {'mode': 'unrecorded', 'origin': where, 'pinned': pinned}
    if where != 'in-tree':
        raise Failure('--built-here needs a binary under the checkout\'s target directory')
    try:
        shown = subprocess.run(['rustc', '-vV'], cwd=source, capture_output=True, encoding='utf-8',
                               errors='replace', check=True, timeout=60).stdout
    except (OSError, subprocess.SubprocessError) as error:
        raise Failure(f'rustc -vV failed: {error}') from None
    rustc = dict(line.split(': ', 1) for line in shown.splitlines() if ': ' in line)
    return {
        'mode': 'native' if rustc.get('host') == target else 'cross',
        'origin': where,
        'pinned': pinned,
        'rustc': rustc.get('release'),
        'rustc_commit': rustc.get('commit-hash'),
        'rustc_host': rustc.get('host'),
        'stated_command': f'cargo build --locked --release --target {target}',
    }


def prepare_work(work, source, binary):
    """The rehearsal directory, new or empty, apart from the checkout, the
    binary's directory and ob's real settings. The check runs again once the
    directory exists."""
    work = work.resolve()
    roots = [source.resolve(), binary.parent, *real_settings()]
    apart(work, roots)
    if work.exists() and (not work.is_dir() or any(work.iterdir())):
        raise Failure(f'--work {work} is not an empty directory. Give a new one')
    made = not work.exists()
    work.mkdir(parents=True, exist_ok=True)
    try:
        apart(work, roots)
    except Failure:
        if made:
            work.rmdir()
        raise
    return work


def apart(work, roots):
    for root in roots:
        if contains(root, work):
            raise Failure(f'--work {work} is inside {root}. Give a directory outside it')
        if contains(work, root):
            raise Failure(f'{root} is inside --work {work}. Give a directory outside it')


def real_settings():
    """Where ob may keep the real user's settings, which a rehearsal never
    enters. The caller's OB_CONFIG_DIR comes first when it is set. Nothing
    here is created or read."""
    found = [Path(os.environ['OB_CONFIG_DIR'])] if os.environ.get('OB_CONFIG_DIR') else []
    home = Path(os.path.expanduser('~'))
    bases = [os.environ.get('APPDATA'), os.environ.get('XDG_CONFIG_HOME'), home / '.config',
             home / 'Library' / 'Application Support']
    found += [Path(base) / 'ob' for base in bases if base]
    return [path.resolve() for path in found]


def settings_dir(work):
    """The sentinel settings folder, which OB_CONFIG_DIR names in the
    isolated environment."""
    return work / 'settings'


def isolated_env(work):
    """The caller's environment without OB_ or proxy settings, with
    OB_CONFIG_DIR naming the sentinel settings and every home, config and
    temporary variable inside work."""
    home = work / 'home'
    env = {key: value for key, value in os.environ.items()
           if not key.upper().startswith('OB_') and 'proxy' not in key.lower()}
    env.update(
        OB_CONFIG_DIR=str(settings_dir(work)),
        HOME=str(home), USERPROFILE=str(home),
        XDG_CONFIG_HOME=str(home / '.config'), XDG_DATA_HOME=str(home / '.local' / 'share'),
        XDG_STATE_HOME=str(home / '.local' / 'state'), XDG_CACHE_HOME=str(home / '.cache'),
        APPDATA=str(home / 'AppData' / 'Roaming'), LOCALAPPDATA=str(home / 'AppData' / 'Local'),
        TMPDIR=str(work / 'tmp'), TEMP=str(work / 'tmp'), TMP=str(work / 'tmp'),
        TERM='dumb', NO_COLOR='1',
    )
    return env


def write_sentinels(work):
    roots = {'settings': settings_dir(work), 'project': work / 'projects' / 'legacy'}
    for (root, *parts), text in SENTINELS.items():
        path = roots[root].joinpath(*parts)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode('utf-8'))
    return roots


def snapshot(root):
    """Each file under root by relative path, with its SHA-256."""
    return {path.relative_to(root).as_posix(): sha256(path)
            for path in sorted(root.rglob('*')) if path.is_file()}


def compare(before, after):
    """The files changed or removed since before, and the files added."""
    changed = sorted(name for name, digest in before.items() if after.get(name) != digest)
    return changed, sorted(after.keys() - before.keys())


def write_tar(path, top, files, epoch):
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode='w', format=tarfile.USTAR_FORMAT) as archive:
        for name, data, mode in [(top, None, 0o755), *((f'{top}/{n}', d, m) for n, d, m in files)]:
            info = tarfile.TarInfo(name)
            info.mtime, info.mode = epoch, mode
            info.uid = info.gid = 0
            info.uname = info.gname = ''
            if data is None:
                info.type = tarfile.DIRTYPE
                archive.addfile(info)
            else:
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
    with open(path, 'xb') as file:
        with gzip.GzipFile(filename='', mode='wb', fileobj=file, mtime=epoch, compresslevel=9) as packed:
            packed.write(raw.getvalue())


def write_zip(path, top, files, epoch):
    stamp = time.gmtime(max(epoch, DEFAULT_EPOCH))[:6]
    with zipfile.ZipFile(path, 'x') as archive:
        for name, data, mode in files:
            info = zipfile.ZipInfo(f'{top}/{name}', stamp)
            info.create_system = 3
            info.external_attr = (0o100000 | mode) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(info, data, compresslevel=9)


def pinned_rust(source):
    return tomllib.loads((source / 'rust-toolchain.toml').read_text(encoding='utf-8'))['toolchain']['channel']


def terms(source):
    """The files of TERMS in the checkout. Another Rust release needs its own standard library notices."""
    library = source / 'crates/usage-reader' / f'rust-{pinned_rust(source)}'
    return [(name, ((library if name == 'COPYRIGHT-library.html' else source) / name).read_bytes(), 0o644)
            for name in TERMS]


def stage(binary, label, target, source, out, epoch, provenance):
    """Write the archive of one build, its provenance and SHA256SUMS into
    the new directory out, and return the archive's path."""
    archive = out / archive_name(label, target)
    out.mkdir(parents=True)
    files = [*terms(source), (program(target), binary.read_bytes(), 0o755)]
    write = write_zip if TARGETS[target][0] == 'windows' else write_tar
    write(archive, f'ob-{label}-{target}', files, epoch)
    record = {
        **provenance,
        'label': label,
        'binary': {'sha256': sha256(binary)},
        'archive': {'name': archive.name, 'sha256': sha256(archive), 'epoch': epoch,
                    'files': [name for name, _, _ in files]},
    }
    (out / 'provenance.json').write_bytes((json.dumps(record, indent=2, sort_keys=True) + '\n').encode())
    write_sums(out, [archive.name, 'provenance.json'])
    return archive


def stage_predecessor(binary, version, candidate_version, target, source, out, epoch, provenance):
    """Stage the predecessor under the version it prints, or under
    <version>+predecessor when that is the candidate's, and return the
    label. Its provenance keeps the format fields of the candidate's, names
    the predecessor's own version and SHA-256 and leaves its source, lock
    file, declared license and build unrecorded."""
    label = version if version != candidate_version else f'{version}+predecessor'
    record = {key: provenance[key] for key in ('format', 'published', 'signature')}
    record.update(
        role='predecessor', target=target, version=version,
        source={'commit': 'unrecorded', 'cargo_lock_sha256': 'unrecorded'},
        build={'mode': 'unrecorded', 'origin': origin(binary, source)},
        licenses={'declared': 'unrecorded', 'included': [*TERMS], 'included_from': 'candidate checkout'},
    )
    stage(binary, label, target, source, out, epoch, record)
    return label


def write_sums(directory, names):
    lines = ''.join(f'{sha256(directory / name)}  {name}\n' for name in sorted(names))
    (directory / 'SHA256SUMS').write_bytes(lines.encode('ascii'))


def read_sums(path):
    try:
        text = path.read_bytes().decode('ascii')
    except UnicodeDecodeError:
        raise Failure(f'{path.name} is not ASCII') from None
    if not text.endswith('\n'):
        raise Failure(f'{path.name} does not end with a newline')
    sums = {}
    for number, line in enumerate(text[:-1].split('\n'), 1):
        match = SUM_LINE.fullmatch(line)
        if not match:
            raise Failure(f'{path.name} line {number} is not a lowercase SHA-256 digest, two spaces and a file name')
        if match[2] in sums:
            raise Failure(f'{path.name} lists {match[2]} twice')
        sums[match[2]] = match[1]
    return sums


def verify(directory, name):
    """Refuse name unless SHA256SUMS beside it lists it with its digest."""
    sums = read_sums(directory / 'SHA256SUMS')
    if name not in sums:
        raise Failure(f'SHA256SUMS lists no {name}')
    found = sha256(directory / name)
    if found != sums[name]:
        raise Failure(f'{name} has SHA-256 {found}, and SHA256SUMS lists {sums[name]}')


def unpack(archive, top, allowed, destination):
    """Write the archive's files into the existing directory destination.
    Every entry must be the directory top, or a regular file top/<name> for
    a name in allowed, each once. Nothing is written until all entries pass."""
    files = {}

    def admit(name, regular, read):
        path = PurePosixPath(name)
        if '\\' in name or path.is_absolute() or '..' in path.parts:
            raise Failure(f'{archive.name} holds an unsafe entry {name!r}')
        if not regular and path.parts == (top,):
            return
        if not regular or len(path.parts) != 2 or path.parts[0] != top or path.parts[1] not in allowed:
            raise Failure(f'{archive.name} holds an unexpected entry {name!r}')
        if path.parts[1] in files:
            raise Failure(f'{archive.name} repeats {name!r}')
        files[path.parts[1]] = read()

    try:
        if archive.name.endswith('.zip'):
            with zipfile.ZipFile(archive) as packed:
                for info in packed.infolist():
                    kind = info.external_attr >> 16 & 0o170000
                    admit(info.filename, not info.is_dir() and kind in (0, 0o100000),
                          lambda: packed.read(info))
        else:
            with tarfile.open(archive, 'r:gz') as packed:
                for member in packed.getmembers():
                    admit(member.name, member.isfile(), lambda: packed.extractfile(member).read())
    except (tarfile.TarError, zipfile.BadZipFile, EOFError, zlib.error, gzip.BadGzipFile) as error:
        raise Failure(f'{archive.name} cannot be read: {error}') from None
    missing = sorted(allowed.keys() - files.keys())
    if missing:
        raise Failure(f'{archive.name} lacks {", ".join(missing)}')
    for name, data in files.items():
        path = destination / name
        with open(path, 'xb') as file:
            file.write(data)
        os.chmod(path, allowed[name])


def fresh_prefix(path):
    try:
        path.mkdir(parents=True)
    except FileExistsError:
        raise Failure(f'{path} already exists. A clean install needs a new directory') from None
    return path


def install(stage_dir, label, target, prefix):
    """Verify one staged archive against SHA256SUMS and unpack it as
    prefix/versions/<label>. The active binary stays as it is."""
    name = archive_name(label, target)
    verify(stage_dir, name)
    versions = prefix / 'versions'
    versions.mkdir(exist_ok=True)
    destination = versions / label
    if destination.exists():
        raise Failure(f'{label} is already installed in {prefix}')
    unpacking = Path(tempfile.mkdtemp(prefix='.unpack-', dir=versions))
    try:
        unpack(stage_dir / name, f'ob-{label}-{target}', dict.fromkeys(TERMS, 0o644) | {program(target): 0o755}, unpacking)
    except BaseException:
        shutil.rmtree(unpacking)
        raise
    unpacking.rename(destination)
    return destination


def read_state(prefix):
    path = prefix / 'state.json'
    return json.loads(path.read_text(encoding='utf-8')) if path.exists() else {}


def replace_file(path, data):
    incoming = path.with_name(f'.{path.name}.new')
    incoming.write_bytes(data)
    os.replace(incoming, path)


def running_from(path):
    """The processes on this Windows computer that run the program at path."""
    listed = subprocess.run(
        ['powershell', '-NoProfile', '-NonInteractive', '-Command',
         'ConvertTo-Json -Compress @(Get-CimInstance Win32_Process | Select-Object ProcessId, ExecutablePath, CommandLine)'],
        stdin=subprocess.DEVNULL, capture_output=True, encoding='utf-8', errors='replace', timeout=60)
    if listed.returncode:
        raise Failure(f'{path} cannot be replaced, and the processes cannot be listed: {listed.stderr.strip()}')
    same = os.path.normcase(os.path.realpath(path))
    return [f"process {process['ProcessId']}, {process['CommandLine']}" for process in json.loads(listed.stdout)
            if process['ExecutablePath'] and os.path.normcase(os.path.realpath(process['ExecutablePath'])) == same]


def replace_program(incoming, path, waits=WAITS):
    """Rename incoming over the program at path, and return how many tries
    were refused before. Windows refuses while a process runs the program,
    which is a failure here. It can also refuse for a moment after the last
    one ended, while the system or a virus scanner still holds the file. Only
    when no process is seen to run it is the rename tried again, after each wait."""
    for refused, wait in enumerate((*waits, None)):
        try:
            os.replace(incoming, path)
            return refused
        except PermissionError as error:
            if not ON_WINDOWS:
                raise
            running = running_from(path)
            if running:
                raise Failure(f'{path} is still running: ' + '; '.join(running)) from error
            if wait is None:
                raise Failure(f'{path} stayed locked for {sum(waits):g} s, and no process that can be seen runs it: {error}') from error
        time.sleep(wait)


def activate(prefix, label, target):
    """Make an installed version the one prefix/bin runs, with one rename of
    a copy, and record the version it replaces for rollback. Returns how many
    tries of the rename were refused."""
    name = program(target)
    chosen = prefix / 'versions' / label / name
    if not chosen.is_file():
        raise Failure(f'{label} is not installed in {prefix}')
    state = read_state(prefix)
    bin_dir = prefix / 'bin'
    bin_dir.mkdir(exist_ok=True)
    incoming = bin_dir / f'.{name}.new'
    shutil.copy2(chosen, incoming)
    refused = replace_program(incoming, bin_dir / name)
    record = {'active': label, 'previous': state.get('active')}
    replace_file(prefix / 'state.json', (json.dumps(record, sort_keys=True) + '\n').encode())
    return refused


def rollback(prefix, target):
    previous = read_state(prefix).get('previous')
    if not previous:
        raise Failure(f'{prefix} records no previous version')
    return activate(prefix, previous, target)


def run(binary, args, env, cwd):
    return subprocess.run([str(binary), *args], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                          capture_output=True, encoding='utf-8', errors='replace', timeout=60)


def version_of(stdout):
    """The version an ob --version line names, or None."""
    match = re.fullmatch(r'ob (\S+) \(OpenBindings [^,()]+, revision [0-9a-f]{7}\)\n?', stdout)
    return match[1] if match else None


def brief(result):
    lines = result.stderr.strip().splitlines()
    return f'exit {result.returncode}' + (f', {lines[-1]}' if lines else '')


def reproducible(checks, first, again, binary, label, target, source, epoch, provenance):
    stage(binary, label, target, source, again, epoch, provenance)
    names = [archive_name(label, target), 'provenance.json', 'SHA256SUMS']
    same = all(sha256(first / name) == sha256(again / name) for name in names)
    checks.record('staging the same build again gives the same bytes', same)


def tamper(checks, staged, work, label, target):
    """A changed archive and an unlisted version are refused before
    anything is unpacked."""
    tampered = work / 'stage' / 'tampered'
    shutil.copytree(staged, tampered)
    archive = tampered / archive_name(label, target)
    data = bytearray(archive.read_bytes())
    data[len(data) // 2] ^= 0xFF
    archive.write_bytes(data)
    prefix = fresh_prefix(work / 'refused')
    checks.refused('a tampered archive is refused', lambda: install(tampered, label, target, prefix))
    checks.refused('a version SHA256SUMS does not list is refused',
                   lambda: install(staged, label + '-unlisted', target, prefix))
    checks.record('the refused installs wrote nothing', not any(prefix.iterdir()))


def clean_install(checks, prefix, staged, version, target, binary, env, cwd):
    fresh_prefix(prefix)
    install(staged, version, target, prefix)
    activate(prefix, version, target)
    active = prefix / 'bin' / program(target)
    result = run(active, ['--version'], env, cwd)
    checks.record('the clean install prints the pinned version',
                  result.returncode == 0 and version_of(result.stdout) == version, result.stdout.strip())
    checks.record('the clean install runs the staged build', sha256(active) == sha256(binary))
    return active


def smoke(checks, binary, env, work):
    new = work / 'projects' / 'new'
    new.mkdir(parents=True)
    for args, expected in [(['--help'], 0), (['show'], 2), (['init', 'new.obi.json'], 0),
                           (['validate', 'new.obi.json'], 0), (['show', 'new.obi.json'], 0), (['kind'], 0)]:
        result = run(binary, args, env, new)
        checks.record(f'ob {" ".join(args)} exits {expected}', result.returncode == expected, brief(result))


def legacy(checks, binary, env, project):
    """A 0.1.0 document is refused as unsupported and left as it was."""
    document = project / 'legacy.obi.json'
    before = document.read_bytes()
    result = run(binary, ['validate', document.name], env, project)
    said = result.stdout + result.stderr
    checks.record('ob validate refuses a 0.1.0 document as unsupported',
                  result.returncode == 3 and 'ERR_UNSUPPORTED_VERSION' in said and '0.1.0' in said, brief(result))
    result = run(binary, ['fmt', document.name], env, project)
    checks.record('ob fmt refuses a 0.1.0 document', result.returncode == 3, brief(result))
    leftovers = sorted(path.name for path in project.iterdir() if path.name.startswith('.ob-'))
    checks.record('the refused 0.1.0 document is unchanged',
                  document.read_bytes() == before and not leftovers, ', '.join(leftovers))


def predecessor(checks, old_binary, binary, kind, env, cwd):
    """Check that a supplied predecessor is another build for the same
    target, and return the version it prints."""
    with open(old_binary, 'rb') as file:
        old_kind = binary_kind(file.read(4096))
    checks.record('the predecessor is built for the target', old_kind == kind, f'{old_kind[0]} {old_kind[1]}')
    old_digest = sha256(old_binary)
    checks.record('the predecessor and the candidate are different builds', old_digest != sha256(binary),
                  f'predecessor {old_digest}')
    old_version = version_of(run(old_binary, ['--version'], env, cwd).stdout)
    if not old_version:
        raise Failure('the predecessor printed no ob --version line')
    return old_version


def upgrade(checks, prefix, stages, expected, target, env, cwd):
    """Install the predecessor, upgrade to the candidate, then roll back and
    forward again, checking which build bin runs after each step."""
    old, new = list(expected)
    active = prefix / 'bin' / program(target)
    fresh_prefix(prefix)

    def runs(label, step, refused):
        digest, version = expected[label]
        shown = version_of(run(active, ['--version'], env, cwd).stdout)
        checks.record(f'{step}, bin runs {label}', sha256(active) == digest and shown == version,
                      f'ob --version names {shown}, {refused} refused tries to replace the program')

    install(stages[old], old, target, prefix)
    runs(old, 'after installing the predecessor', activate(prefix, old, target))
    install(stages[new], new, target, prefix)
    runs(new, 'after upgrading', activate(prefix, new, target))
    checks.record('the upgrade keeps the predecessor installed',
                  (prefix / 'versions' / old / program(target)).is_file())
    runs(old, 'after rolling back', rollback(prefix, target))
    runs(new, 'after rolling forward again', rollback(prefix, target))


def rehearse(args):
    source = args.source.resolve()
    binary = args.binary.resolve(strict=True)
    manifest = tomllib.loads((source / 'Cargo.toml').read_text(encoding='utf-8'))['package']
    version = manifest['version']
    with open(binary, 'rb') as file:
        kind = binary_kind(file.read(4096))
    target = args.target or target_of(kind)
    system, arch, required = TARGETS[target]
    work = prepare_work(args.work, source, binary)
    here = host()
    checks = Checks()
    notes = []
    print(f'target {target} ({"required" if required else "optional"}), '
          f'runner {here[0]} {here[1]}, binary {kind[0]} {kind[1]}', flush=True)

    def attempt(name, action):
        try:
            return action()
        except (Failure, OSError, subprocess.SubprocessError) as error:
            checks.record(name, False, str(error))

    checks.record('the binary is built for the target', kind == (system, arch), f'{kind[0]} {kind[1]}')
    checks.record('Cargo.toml keeps publish = false', manifest.get('publish') is False)
    build = attempt('the build is recorded', lambda: build_record(source, target, binary, args.built_here))
    build = build or {'mode': 'unrecorded', 'origin': origin(binary, source)}
    if 'rustc' in build:
        checks.record('rustc is the pinned toolchain', build['rustc'] == build['pinned'],
                      f"{build['rustc']}, pinned {build['pinned']}")
    mode = execution(kind, here)
    env = isolated_env(work)
    (work / 'tmp').mkdir()
    roots = write_sentinels(work)
    before = {name: snapshot(root) for name, root in roots.items()}
    stages = work / 'stage'
    provenance = {
        'format': 'ob distribution rehearsal 1',
        'published': False,
        'signature': 'none',
        'target': target,
        'version': version,
        'source': {'repository': manifest.get('repository'), 'commit': args.commit or 'unrecorded',
                   'pull_request_head': args.head_commit,
                   'cargo_lock_sha256': sha256(source / 'Cargo.lock')},
        'build': build,
        'licenses': {'declared': manifest.get('license'), 'included': [*TERMS]},
    }
    candidate = {**provenance, 'role': 'candidate'}
    staged = stages / 'candidate'
    archive = attempt('staging the candidate',
                      lambda: stage(binary, version, target, source, staged, args.epoch, candidate))
    if archive:
        attempt('staging again', lambda: reproducible(checks, staged, stages / 'repeat', binary, version,
                                                      target, source, args.epoch, candidate))
        attempt('refusing a tampered archive', lambda: tamper(checks, staged, work, version, target))
    if mode != 'untested':
        try:
            run(binary, ['--version'], env, work)
        except OSError as error:
            notes.append(f'this runner could not start the binary: {error}')
            mode = 'untested'

    def upgrade_phase():
        if args.predecessor:
            old_binary = args.predecessor.resolve(strict=True)
            old_version = predecessor(checks, old_binary, binary, kind, env, work)
        else:
            old_binary, old_version = binary, version
        old = stage_predecessor(old_binary, old_version, version, target, source, stages / 'predecessor',
                                args.epoch, provenance)
        expected = {old: (sha256(old_binary), old_version), version: (sha256(binary), version)}
        upgrade(checks, work / 'upgrade', {old: stages / 'predecessor', version: staged},
                expected, target, env, work)

    if archive and mode != 'untested':
        active = attempt('the clean install',
                         lambda: clean_install(checks, work / 'clean', staged, version, target, binary, env, work))
        if active:
            attempt('the smoke run', lambda: smoke(checks, active, env, work))
            attempt('the 0.1.0 refusal', lambda: legacy(checks, active, env, roots['project']))
        attempt('the upgrade and rollback', upgrade_phase)
    for name, root in roots.items():
        changed, added = compare(before[name], snapshot(root))
        checks.record(f'the sentinel {name} files are unchanged', not changed, ', '.join(changed))
        if name == 'project':
            checks.record('nothing was added to the 0.1 project', not added, ', '.join(added))
        elif added:
            notes.append(f'ob added to the isolated settings directory: {", ".join(added)}')

    result = verdict(checks.failed, mode, build['mode'])
    report = {
        'target': target,
        'required': required,
        'version': version,
        'runner': {'os': here[0], 'arch': here[1], 'python_arch': platform.machine(),
                   'actions': {key: os.environ[key] for key in ('RUNNER_OS', 'RUNNER_ARCH', 'ImageOS', 'ImageVersion')
                               if key in os.environ}},
        'binary': {'path': str(binary), 'sha256': sha256(binary), 'os': kind[0], 'arch': kind[1]},
        'execution': mode,
        'build': build,
        'predecessor': 'supplied' if args.predecessor else 'same build under another label',
        'signature': 'not verified',
        'checks': checks.results,
        'notes': notes,
        'limits': LIMITS,
        'verdict': result,
    }
    text = json.dumps(report, indent=2, sort_keys=True) + '\n'
    (work / 'report.json').write_text(text, encoding='utf-8')
    print(text, end='')
    print(f'{result} | {target} | execution {mode} | build {build["mode"]} {build["origin"]} | '
          f'{work / "report.json"}')
    return exit_status(result, args.require_native)


def commit(value):
    if not COMMIT.fullmatch(value):
        raise argparse.ArgumentTypeError('a commit is 7 to 40 lowercase hexadecimal digits')
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--binary', type=Path, required=True, help='the locally built ob or ob.exe')
    parser.add_argument('--work', type=Path, required=True,
                        help='a new or empty directory outside the checkout and the binary\'s directory')
    parser.add_argument('--target', choices=sorted(TARGETS), help='the target triple, inferred from the binary when omitted')
    parser.add_argument('--source', type=Path, default=ROOT, help='the checkout the binary was built from')
    parser.add_argument('--predecessor', type=Path, help='an earlier Rust build of ob to upgrade from')
    parser.add_argument('--built-here', action='store_true',
                        help='state that --binary was built in --source by cargo build --locked --release --target TARGET')
    parser.add_argument('--require-native', action='store_true',
                        help='exit 1 unless execution and build are both native')
    parser.add_argument('--commit', type=commit, help='the source commit that was built')
    parser.add_argument('--head-commit', type=commit, help='the pull request head commit')
    parser.add_argument('--epoch', type=int, default=int(os.environ.get('SOURCE_DATE_EPOCH', DEFAULT_EPOCH)),
                        help='the timestamp archive entries carry')
    args = parser.parse_args()
    try:
        return rehearse(args)
    except (Failure, OSError) as error:
        print(f'error: {error}', file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())
