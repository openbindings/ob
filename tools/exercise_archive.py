"""Independently install and call the staged ob archive. Keep only answers in the report."""
import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import platform
import stat
import subprocess
import tarfile
import tempfile
import threading
import zipfile


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def embedded_modules(packages, executable):
    """Check the two inputs to include_bytes! against the archived executable."""
    found = {}
    for role, crate in [('usage', 'ob-usage-reader'), ('jsonata', 'openbindings-jsonata')]:
        manifests = [Path(p['manifest_path']) for p in packages if p['name'] == crate]
        require(len(manifests) == 1, f'expected one {crate} package')
        data = (manifests[0].parent / 'src' / 'guest.wasm').read_bytes()
        require(data.startswith(b'\0asm\x01\0\0\0') and len(data) > 8, f'invalid {role} module header')
        require(data in executable, f'missing {role} module bytes')
        found[role] = dict(package=crate, size=len(data), sha256=digest(data))
    return found


def unpack(path, top, executable):
    """Read by exact names. Never unpack paths supplied by the archive."""
    files = {}

    def add(name, mode, contents):
        leaf = name.rpartition('/')[2]
        require(leaf and name == f'{top}/{leaf}' and leaf not in files, 'invalid archive member')
        require(mode == (0o755 if leaf == executable else 0o644), 'wrong permission bits')
        files[leaf] = contents

    if executable == 'ob.exe':
        with zipfile.ZipFile(path) as archive:
            for item in archive.infolist():
                mode = item.external_attr >> 16
                require(stat.S_ISREG(mode), 'not a regular file')
                add(item.filename, stat.S_IMODE(mode), archive.read(item))
    else:
        with tarfile.open(path, 'r:gz') as archive:
            directory = False
            for item in archive:
                if item.isdir() and item.name == top and not directory:
                    require(item.mode == 0o755, 'wrong directory mode')
                    directory = True
                    continue
                require(item.isfile(), 'unexpected link or directory')
                add(item.name, item.mode, archive.extractfile(item).read())
            require(directory, 'missing top directory')
    return files


def literal(home, run):
    # A single exact array, including a duplicate value, must survive installation.
    value = [9007199254740993, None, 9007199254740993]
    doc = {'openbindings': '0.2.0', 'operations': {'answer': {}},
           'sources': {'fixed': {'kind': 'local.json-literal.r1'}},
           'bindings': {'constant': {'operation': 'answer', 'source': 'fixed', 'data': value}}}
    (home / 'fixed.obi.json').write_text(json.dumps(doc), encoding='utf-8')
    run('validate', 'fixed.obi.json', '--kinds')
    output = run('invoke', 'fixed.obi.json', 'answer', '--no-input', '-F', 'json', '--timeout', '10s')
    actual = json.loads(output)
    require(json.dumps(actual) == json.dumps(value), 'unexpected literal answer')
    return actual


def invoke(home, run):
    calls = []
    value = '9007199254740993'

    class Echo(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            calls.append(self.path)
            reply = value.encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(reply)))
            self.end_headers()
            self.wfile.write(reply)

    with http.server.HTTPServer(('127.0.0.1', 0), Echo) as server:
        spec = {'openapi': '3.1.0', 'info': {'title': 'Example', 'version': '1'},
                'servers': [{'url': f'http://127.0.0.1:{server.server_port}'}],
                'paths': {'/number': {'get': {'responses': {'200': {
                    'description': 'OK', 'content': {'application/json': {}}}}}}}}
        doc = {'openbindings': '0.2.0', 'operations': {'read': {}},
               'sources': {'api': {'kind': 'local.openapi-3.1.r3', 'data': {'document': spec}}},
               'bindings': {'get': {'operation': 'read', 'source': 'api',
                                    'data': {'method': 'get', 'path': '/number'}}}}
        (home / 'example.obi.json').write_text(json.dumps(doc), encoding='utf-8')
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            output = run('invoke', 'example.obi.json', 'read', '--input', '{}', '-F', 'json', '--timeout', '10s')
        finally:
            server.shutdown()
            thread.join()
    require(calls == ['/number'] and output == value, 'unexpected receiver calls or value')
    return {'response': value, 'output': output, 'requests': calls, 'exit': 0}


def exercise(work, source, binary, target):
    folder = work / 'stage' / 'candidate'
    report = json.loads((work / 'report.json').read_bytes())
    provenance = (folder / 'provenance.json').read_bytes()
    record = json.loads(provenance)
    require(report['verdict'] == 'qualified' and report['execution'] == 'native', 'not a native pass')
    require(record['target'] == report['target'] == target, 'target mismatch')
    version = report['version']
    require(all(s and s.isascii() and all(c.isalnum() or c in '.+-_' for c in s)
                for s in (target, version)), 'invalid archive label')
    top = f'ob-{version}-{target}'
    windows = 'windows' in target
    name = 'ob.exe' if windows else 'ob'
    archive = folder / (top + ('.zip' if windows else '.tar.gz'))
    require(archive.name == record['archive']['name'] and archive.parent == folder, 'archive name')
    checksum = digest(archive.read_bytes())
    require(checksum == record['archive']['sha256'], 'archive changed')
    sums = (folder / 'SHA256SUMS').read_bytes()
    require(sorted(sums.decode().splitlines()) == sorted([f'{checksum}  {archive.name}',
            f'{digest(provenance)}  provenance.json']), 'candidate checksums')
    files = unpack(archive, top, name)
    library = source / 'crates' / 'usage-reader' / ('rust-' + report['build']['rustc'])
    notices = {'LICENSE': source, 'THIRD-PARTY-NOTICES.txt': source, 'COPYRIGHT-library.html': library}
    require(set(files) == set(notices) | {name}, 'unexpected contents')
    require(all(files[k] and files[k] == (p / k).read_bytes() for k, p in notices.items()), 'wrong notices')
    built = digest(binary.read_bytes())
    require(built == digest(files[name]) == report['binary']['sha256'] == record['binary']['sha256'],
            'different executable')
    lock = digest((source / 'Cargo.lock').read_bytes())
    require(lock == record['source']['cargo_lock_sha256'], 'changed lock')
    metadata = subprocess.check_output(['cargo', 'metadata', '--format-version', '1', '--locked',
                                        '--filter-platform', target], cwd=source)
    modules = embedded_modules(json.loads(metadata)['packages'], files[name])
    with tempfile.TemporaryDirectory() as temp:
        home = Path(temp)
        prefix = home / 'ob-0.2'
        keep = {key: os.environ[key] for key in ('PATH', 'SYSTEMROOT', 'SystemRoot') if key in os.environ}
        env = {**keep, **{key: temp for key in ('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'TMP', 'TEMP',
                                                'TMPDIR', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME')},
               'OB_CONFIG_DIR': str(home / 'config')}

        # Use the consumer's installation tool after inspecting every member.
        if windows:
            install = 'Expand-Archive'
            command = ['powershell.exe', '-NoProfile', '-NonInteractive', '-Command',
                       "$ErrorActionPreference = 'Stop'\n"
                       "Expand-Archive -LiteralPath $env:OB_ARCHIVE -DestinationPath ob-0.2-new\n"
                       "Move-Item -Path 'ob-0.2-new/ob-*' -Destination ob-0.2"]
        else:
            install = 'tar'
            prefix.mkdir()
            command = ['tar', '-xzf', str(archive.resolve()), '-C', str(prefix), '--strip-components', '1']
        subprocess.run(command, env={**env, 'OB_ARCHIVE': str(archive.resolve())}, cwd=home,
                       stdin=subprocess.DEVNULL, check=True, timeout=90)
        require({item.name for item in prefix.iterdir()} == set(files), 'incomplete installation')
        for leaf, content in files.items():
            item = prefix / leaf
            require(item.is_file() and not item.is_symlink() and item.read_bytes() == content,
                    'installed contents differ')
        program = prefix / name
        before = digest(program.read_bytes())
        require(before == built and (windows or os.access(program, os.X_OK)), 'installed program cannot run')
        commands = []

        def run(*args):
            proc = subprocess.run([str(program), *args], cwd=home, env=env, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=60)
            require(proc.returncode == 0, f'ob {args[0]} failed with {proc.returncode}')
            commands.append({'args': list(args), 'exit': proc.returncode})
            return proc.stdout.decode().strip()

        line = run('--version')
        require(line.startswith(f'ob {version} '), 'wrong version')
        kinds = run('kind').splitlines()
        require(len(kinds) > 1 and all('invoke' in row for row in kinds[1:]), 'missing invocation support')
        result = invoke(home, run)
        fixed = literal(home, run)
        installed = digest(program.read_bytes())
        require(installed == built, 'installed executable changed')
    return dict(modules=modules, commands=commands, installer=install, prelaunch=before, installed_path='ob-0.2/' + name,
                entries={k: {'size': len(v), 'mode': '0755' if k == name else '0644', 'sha256': digest(v)}
                         for k, v in files.items()},
                version=line, kind=kinds, target=target, system=platform.system(), machine=platform.machine(),
                source=record['source']['commit'], lock=lock, archive=checksum, built=built, installed=installed,
                notices={k:digest(files[k]) for k in notices}, invocation=result, literal=fixed,
                sums=digest(sums), provenance=digest(provenance), run=os.environ.get('GITHUB_RUN_ID'),
                attempt=os.environ.get('GITHUB_RUN_ATTEMPT'),
                cargo=subprocess.check_output(['cargo', '--version'], cwd=source, text=True).strip())


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work', type=Path, required=True)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--target', required=True)
    args = parser.parse_args()
    path = args.work / 'report.json'
    report = json.loads(path.read_bytes())
    require('consumer' not in report, 'already exercised')
    report['consumer'] = exercise(args.work, Path.cwd(), args.binary, args.target)
    require(Path(report['binary']['path']).resolve() == args.binary.resolve(), 'wrong tested program')
    # Preserve the relative build location without the runner's private prefix.
    report['binary']['path'] = args.binary.resolve().relative_to(Path.cwd()).as_posix()
    path.write_bytes((json.dumps(report, indent=2, sort_keys=True) + '\n').encode())
