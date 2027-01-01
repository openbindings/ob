"""Prepare and check the files of an ob release. It publishes nothing.

gate     refuses a commit that is not ready to be released
collect  gathers the archives of every target into one directory
sign     signs that directory's SHA256SUMS with a key from the environment
verify   checks the signature and every file against the expected version and commit
notes    prints the changelog entry of a version and the systems it leaves out
draft    checks GitHub's list of releases before and after the draft is made

.github/workflows/release-archives.yml runs these, and tools/rehearse_signing.py
runs collect, sign and verify with throwaway keys. The tool opens no network
connection. See docs/releasing-archives.md.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib

import distribution as d

HOLD = '**Publication is currently disabled.**'
IDENTITY = 'ob-release'
NAMESPACE = 'ob-release'
SUMS = 'SHA256SUMS'
SIGNATURE = 'SHA256SUMS.sig'
VERSION = re.compile(r'\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?')
COMMIT = re.compile(r'[0-9a-f]{40}')
REQUIRED = {target for target, (_, _, required) in d.TARGETS.items() if required}
CHECKER = Path(__file__).resolve().with_name('check-archive-signature.py')


def provenance_name(version):
    return f'ob-{version}-provenance.json'


def git(source, *args):
    result = subprocess.run(['git', '-C', str(source), *args], capture_output=True, text=True, timeout=60)
    if result.returncode:
        raise d.Failure(f'git {" ".join(args)} failed: {result.stderr.strip()}')
    return result.stdout.strip()


def changelog_entry(source, version):
    """The dated entry of version, without its heading."""
    text = (source / 'CHANGELOG.md').read_text(encoding='utf-8')
    heading = re.search(rf'(?m)^## {re.escape(version)} \u2014 \d{{4}}-\d{{2}}-\d{{2}}$', text)
    if not heading:
        raise d.Failure(f'CHANGELOG.md has no dated entry for {version}')
    return re.split(r'(?m)^## ', text[heading.end():], maxsplit=1)[0].strip() + '\n'


def gate(source, version, ref, branch):
    """Refuse unless source is checked out at the annotated tag of version,
    the tag's commit is on branch, and the hold is lifted there."""
    if not VERSION.fullmatch(version):
        raise d.Failure(f'{version!r} is not a version')
    if HOLD in (source / 'RELEASING.md').read_text(encoding='utf-8'):
        raise d.Failure('RELEASING.md says that publication is disabled')
    declared = tomllib.loads((source / 'Cargo.toml').read_text(encoding='utf-8'))['package']['version']
    if declared != version:
        raise d.Failure(f'Cargo.toml declares {declared}, not {version}')
    changelog_entry(source, version)
    tag = f'refs/tags/v{version}'
    if ref != tag:
        raise d.Failure(f'the run was started from {ref}, not {tag}')
    if git(source, 'cat-file', '-t', tag) != 'tag':
        raise d.Failure(f'{tag} is not an annotated tag')
    commit = git(source, 'rev-parse', 'HEAD')
    if git(source, 'rev-parse', f'{tag}^{{commit}}') != commit:
        raise d.Failure(f'{tag} does not name the checked out commit {commit}')
    if git(source, 'merge-base', commit, branch) != commit:
        raise d.Failure(f'{commit} is not on {branch}')
    return commit


def collect(incoming, version, commit, out):
    """Copy the staged archive of each target from incoming/<any name>/ into
    the new directory out, with one provenance file and one SHA256SUMS."""
    if not VERSION.fullmatch(version) or not COMMIT.fullmatch(commit):
        raise d.Failure('collect needs a version and a full commit')
    builds = {}
    for stage in sorted(path for path in incoming.iterdir() if path.is_dir()):
        record = json.loads((stage / 'provenance.json').read_text(encoding='utf-8'))
        target = record['target']
        if target not in d.TARGETS or target in builds:
            raise d.Failure(f'{stage.name} holds an unknown or repeated target {target}')
        name = d.archive_name(version, target)
        found = {path.name for path in stage.iterdir()}
        if found != {name, 'provenance.json', SUMS}:
            raise d.Failure(f'{stage.name} holds {", ".join(sorted(found))}, not the files of {name}')
        for listed in (name, 'provenance.json'):
            d.verify(stage, listed)
        expected = {'version': version, 'commit': commit, 'archive': d.sha256(stage / name), 'mode': 'native'}
        stated = {'version': record['version'], 'commit': record['source']['commit'],
                  'archive': record['archive']['sha256'], 'mode': record['build']['mode']}
        for key, value in expected.items():
            if stated[key] != value:
                raise d.Failure(f'{stage.name} records {key} {stated[key]}, not {value}')
        builds[target] = (stage / name, record)
    missing = REQUIRED - builds.keys()
    if missing:
        raise d.Failure(f'no archive for the required {", ".join(sorted(missing))}')
    sources = {json.dumps(record['source'], sort_keys=True) for _, record in builds.values()}
    if len(sources) != 1:
        raise d.Failure('the archives were not built from one source')
    out.mkdir()
    for path, _ in builds.values():
        shutil.copyfile(path, out / path.name)
    release = {
        'format': 'ob release provenance 1',
        'version': version,
        'source': json.loads(sources.pop()),
        'targets': {target: {key: record[key] for key in ('archive', 'binary', 'build', 'licenses')}
                    for target, (_, record) in sorted(builds.items())},
    }
    name = provenance_name(version)
    (out / name).write_bytes((json.dumps(release, indent=2, sort_keys=True) + '\n').encode())
    d.write_sums(out, [name, *(path.name for path, _ in builds.values())])
    return sorted(builds)


def sign(dist, variable, namespace):
    """Sign SHA256SUMS with the unencrypted private key the environment
    variable holds. The key touches the disk only in a private directory that
    is removed before this returns."""
    key = os.environ.get(variable, '')
    if not key.strip():
        raise d.Failure(f'{variable} holds no signing key')
    signature = dist / SIGNATURE
    if signature.exists():
        raise d.Failure(f'{signature} already exists')
    with tempfile.TemporaryDirectory(prefix='ob-release-sign-') as scratch:
        path = Path(scratch, 'key')
        with open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w', encoding='ascii', newline='\n') as file:
            file.write(key.strip().replace('\r\n', '\n') + '\n')
        # No agent, no passphrase prompt and none of the caller's settings.
        env = {name: os.environ[name] for name in ('PATH', 'SYSTEMROOT', 'WINDIR') if name in os.environ}
        env.update(HOME=scratch, USERPROFILE=scratch, SSH_ASKPASS_REQUIRE='never')
        with open(dist / SUMS, 'rb') as manifest:
            result = subprocess.run(['ssh-keygen', '-q', '-Y', 'sign', '-f', str(path), '-n', namespace],
                                    stdin=manifest, capture_output=True, env=env, timeout=30)
    if result.returncode:
        raise d.Failure('ssh-keygen did not sign SHA256SUMS')
    signature.write_bytes(result.stdout)


def verify(dist, version, commit, signers, fingerprint, identity, namespace):
    """Refuse unless dist holds exactly the files of version, built from
    commit, each listed in a SHA256SUMS that the pinned key signed."""
    names = set(d.read_sums(dist / SUMS))
    provenance = provenance_name(version)
    archives = {d.archive_name(version, target): target for target in d.TARGETS}
    needed = {provenance, *(name for name, target in archives.items() if target in REQUIRED)}
    if needed - names:
        raise d.Failure(f'SHA256SUMS lists no {", ".join(sorted(needed - names))}')
    if names - archives.keys() - {provenance}:
        raise d.Failure(f'SHA256SUMS lists {", ".join(sorted(names - archives.keys() - {provenance}))}, '
                        f'which {version} does not have')
    found = {path.name for path in dist.iterdir()}
    if found != names | {SUMS, SIGNATURE}:
        raise d.Failure('missing or unexpected files: ' + ', '.join(sorted(found ^ (names | {SUMS, SIGNATURE}))))
    for name in sorted(names):
        result = subprocess.run(
            [sys.executable, '-I', '-B', str(CHECKER), str(dist / name), '--manifest', str(dist / SUMS),
             '--signature', str(dist / SIGNATURE), '--allowed-signers', str(signers), '--identity', identity,
             '--namespace', namespace, '--fingerprint', fingerprint], capture_output=True, text=True, timeout=60)
        if result.returncode:
            raise d.Failure(result.stderr.strip() or f'the check of {name} exited {result.returncode}')
    record = json.loads((dist / provenance).read_text(encoding='utf-8'))
    recorded = {entry['archive']['name']: entry['archive']['sha256'] for entry in record['targets'].values()}
    if record['version'] != version or recorded != {n: d.sha256(dist / n) for n in names - {provenance}}:
        raise d.Failure(f'{provenance} does not describe these archives')
    if record['source']['commit'] != commit:
        raise d.Failure(f'{provenance} names commit {record["source"]["commit"]}, not {commit}')
    return sorted(names)


def notes(source, version, dist):
    """The changelog entry, and the targets dist has no archive for."""
    names = d.read_sums(dist / SUMS)
    missing = [target for target in sorted(d.TARGETS) if d.archive_name(version, target) not in names]
    text = changelog_entry(source, version)
    if missing:
        text += '\nThis release has no archive for ' + ', '.join(f'`{target}`' for target in missing) + '.\n'
    return text


def draft(releases, version, dist):
    """Check the pages of GitHub's release list. Without dist, refuse if a
    release of version exists, a draft that an earlier run left behind
    included. With dist, refuse unless the one release is a draft that holds
    exactly the files of dist."""
    tag = f'v{version}'
    found = [release for page in json.loads(releases.read_text(encoding='utf-8')) for release in page
             if release['tag_name'] == tag]
    if dist is None:
        if found:
            kind = 'draft' if found[0]['draft'] else 'published release'
            raise d.Failure(f'a {kind} for {tag} exists already. Delete a draft by hand, then start again')
        return f'no release for {tag} exists'
    if len(found) != 1 or not found[0]['draft']:
        raise d.Failure(f'expected one draft for {tag}, found {len(found)} releases')
    uploaded = {asset['name']: asset['digest'] for asset in found[0]['assets'] if asset['state'] == 'uploaded'}
    expected = {path.name: f'sha256:{d.sha256(path)}' for path in dist.iterdir()}
    wrong = sorted(name for name in uploaded.keys() | expected.keys() if uploaded.get(name) != expected.get(name))
    if wrong:
        raise d.Failure(f'the draft for {tag} is incomplete or differs in {", ".join(wrong)}. Delete it by hand')
    return f'the draft for {tag} holds all {len(expected)} files'


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest='command', required=True)

    def command(name, *options):
        chosen = commands.add_parser(name)
        for option, settings in options:
            chosen.add_argument(option, **({'required': True} | settings))

    path = {'type': Path}
    source = ('--source', {'type': Path, 'default': d.ROOT, 'required': False})
    namespace = ('--namespace', {'default': NAMESPACE, 'required': False})
    command('gate', source, ('--version', {}), ('--ref', {}), ('--branch', {}))
    command('collect', ('--from', path | {'dest': 'incoming'}), ('--version', {}), ('--commit', {}), ('--out', path))
    command('sign', ('--dist', path), ('--key-variable', {}), namespace)
    command('verify', ('--dist', path), ('--version', {}), ('--commit', {}), ('--signers', path), ('--fingerprint', {}),
            ('--identity', {'default': IDENTITY, 'required': False}), namespace)
    command('notes', source, ('--version', {}), ('--dist', path))
    command('draft', ('--releases', path), ('--version', {}), ('--dist', path | {'required': False}))
    args = parser.parse_args()
    try:
        if args.command == 'gate':
            print(f'{args.version} may be built from {gate(args.source, args.version, args.ref, args.branch)}')
        elif args.command == 'collect':
            print('collected ' + ', '.join(collect(args.incoming, args.version, args.commit, args.out)))
        elif args.command == 'sign':
            sign(args.dist, args.key_variable, args.namespace)
            print(f'signed {args.dist / SUMS}')
        elif args.command == 'verify':
            names = verify(args.dist, args.version, args.commit, args.signers, args.fingerprint, args.identity,
                           args.namespace)
            print('verified ' + ', '.join(names))
        elif args.command == 'notes':
            print(notes(args.source, args.version, args.dist), end='')
        else:
            print(draft(args.releases, args.version, args.dist))
    except (d.Failure, OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        print(f'refused: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
