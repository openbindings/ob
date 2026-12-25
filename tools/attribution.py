#!/usr/bin/env python3
"""Regenerate ob's third-party attribution inventory from the locked dependencies.

This follows the SDK's tools/attribution.py, with one inventory for the binary.

* The inventory is the union of the six distribution targets' closures and those
  of the WebAssembly modules in MODULES, which are built from their own lock
  files and embedded. Each is read with offline, locked Cargo metadata filtered
  to that target, with default features, so a missing lock file is an error.
  Normal and build edges are followed, and edges that are only for development
  are not. ob itself is left out.
* A package's notices are its files, at any depth and in any case, that are in a
  directory named for licenses, such as .licenses or LICENSES, or whose names
  start with LICENSE, UNLICENSE, COPYING, COPYRIGHT, NOTICE or THIRD-PARTY, have
  NOTICE or NOTICES as a word, or are AUTHORS. That includes the notices of the
  evaluator module that openbindings-jsonata embeds.
* A package has its own terms when a license file at its root holds the wording of
  a license. Its name may add only words of the package's declared license, as in
  LICENSE-MIT, and .txt or .md. Another license file, such as LICENSE-vendored or
  one in LICENSES, counts only if a root license file so named points to it. An
  AUTHORS or NOTICE file, a third-party notice, a vendored directory's license and
  a file that only names a license do not count.
* A Git package without its own terms also takes the license and notice files at
  the root of its repository.
* A registry package without its own terms also takes its exact name and
  version's entries in attribution/retrieved/index.json. Each text is stored by
  SHA-256 with a URL pinned to a commit, which must be the commit the package
  records in its .cargo_vcs_info.json. This tool never fetches one.
* A package still without its own terms is an error, so a new gap fails --check.
* SHA-256 covers the original bytes. The rendered text has LF line ends.

Each embedded module's own closure also gives the THIRD-PARTY-NOTICES.txt of the crate
that embeds it, so the packaged crate carries them.

Notices found only in source comments are not collected. This inventory does not
cover the Rust standard library, whose notices are in crates/usage-reader, and makes
no claim that the texts satisfy any license.

After a dependency or a Cargo.lock changes, run `python3 tools/attribution.py`. It
lets Cargo fetch what the lock files name, unless CARGO_NET_OFFLINE is set, and
rewrites the files. --check reads only fetched sources and writes nothing.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

from distribution import TARGETS

ROOT = Path(__file__).resolve().parents[1]
RETRIEVED = ROOT / 'tools/attribution/retrieved'
MODULES = ['crates/usage-reader/guest/Cargo.toml']
SCOPE = ('normal and build dependency closure with default features, that of each embedded WebAssembly module '
         'included; development-only edges excluded')
PREAMBLE = (
    'ob third-party attribution\n\n'
    'This file retains the license and notice texts found for the dependency closure of ob on its '
    'distribution targets, including build dependencies conservatively. Declared license expressions '
    'are metadata, not a replacement for the reproduced terms.\n'
)
MODULE_PREAMBLE = (
    'Third-party attribution of an embedded WebAssembly module\n\n'
    'This file retains the license and notice texts found for the dependency closure of the module that '
    'this crate embeds, including build dependencies conservatively. Declared license expressions are '
    'metadata, not a replacement for the reproduced terms. The Rust standard library has its own file.\n'
)
LICENSE = r'(?:un)?licen[cs]e|copying|copyright'
LICENSE_DIRECTORY = re.compile(r'\.?licen[cs]es?', re.I)
NOTICE = re.compile(rf'{LICENSE}|third[-_]?party|(.*[-_. ])?notices?([-_. ]|$)|authors(\.(txt|md))?$', re.I)
POINTED = re.compile(rf'(?:{LICENSE})[^/]*|{LICENSE_DIRECTORY.pattern}/[^/]+', re.I)
# Wording from the operative text of a license, which a pointer to one lacks.
TERMS = re.compile(
    r'permission is hereby granted|permission to use, copy, modify|redistribution and use in source and binary'
    r'|terms and conditions for use, reproduction|free and unencumbered software|provided .as.is., without any express'
    r'|mozilla public license version 2\.0 =|overtly, fully, permanently, irrevocably and unconditionally waives', re.I)
PINNED = re.compile(r'https://raw\.githubusercontent\.com/[^/]+/[^/]+/([0-9a-f]{40})/[^\s]+')


def supplements(directory):
    """The stored upstream texts by package name and version."""
    result = {}
    for entry in json.loads((directory / 'index.json').read_text(encoding='utf-8'))['notices']:
        data = (directory / f"{entry['sha256']}.txt").read_bytes()
        if hashlib.sha256(data).hexdigest() != entry['sha256']:
            raise ValueError(f"stored text does not match its SHA-256: {entry['sha256']}.txt")
        result.setdefault((entry['name'], entry['version']), []).append((entry['path'], data, entry['retrieved_from']))
    return result


def retrieved(package, source, stored):
    notices = stored.get((package['name'], package['version']), [])
    for path, _, url in notices:
        pinned = PINNED.fullmatch(url)
        commit = json.loads((source / '.cargo_vcs_info.json').read_text(encoding='utf-8'))['git']['sha1']
        if not pinned or pinned[1] != commit:
            raise ValueError(f"{package['name']} {package['version']}: {path} is not from its recorded commit {commit}")
    return notices


def repository_root(source):
    for directory in source.parents:
        if (directory / '.git').exists():
            return directory
    raise ValueError(f'no Git checkout root for {source}')


def is_notice(path):
    *directories, name = path.split('/')
    return bool(NOTICE.match(name) or any(LICENSE_DIRECTORY.fullmatch(d) for d in directories))


def names_own_license(path, declared):
    named = re.fullmatch(rf'(?:{LICENSE})([^/]*)', path.removeprefix('repository/'), re.I)
    words = re.compile(r'[a-z]+|[0-9]+')
    return bool(named) and set(words.findall(named[1].lower())) <= {*words.findall((declared or '').lower()), 'txt', 'md'}


def has_own_terms(notices, declared):
    """Whether a stored text, or a license file that is the package's own, holds license wording."""
    texts = {path: ' '.join(data.decode('utf-8', 'replace').split()) for path, data, _ in notices}
    own = {path for path in texts if names_own_license(path, declared)}
    pointed = {path for path in texts if POINTED.fullmatch(path) and any(path in texts[file] for file in own)}
    return any(TERMS.search(texts[path]) for path in own | pointed | {path for path, _, url in notices if url})


def notices_of(package, stored):
    """Each notice as its path, its bytes and the URL it was retrieved from, if any."""
    source = Path(package['manifest_path']).resolve().parent
    origin = package['source'] or 'path'
    if not origin.startswith(('registry+', 'git+')):
        raise ValueError(f"unsupported source for {package['name']}: {origin}")
    paths = {p.relative_to(source).as_posix(): p for p in source.rglob('*') if p.is_file()}
    notices = [(path, paths[path].read_bytes(), None) for path in sorted(paths) if is_notice(path)]
    if not has_own_terms(notices, package['license']):
        if origin.startswith('git+'):
            notices += [(f'repository/{p.name}', p.read_bytes(), None) for p in sorted(repository_root(source).iterdir())
                        if p.is_file() and re.match(rf'{LICENSE}|notice', p.name, re.I)]
        else:
            notices += retrieved(package, source, stored)
    if not has_own_terms(notices, package['license']):
        raise ValueError(f"no license terms for {package['name']} {package['version']}. Add its upstream text, pinned to "
                         'the commit it was published from, to tools/attribution/retrieved')
    return notices


def closure(target, offline=True, manifest='Cargo.toml'):
    result = subprocess.run(
        ['cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', target, '--manifest-path',
         manifest, *['--offline'] * offline],
        cwd=ROOT, capture_output=True, text=True, encoding='utf-8')
    if result.returncode:
        raise ValueError(f'cargo metadata failed for {manifest} on {target}:\n{result.stderr.rstrip()}')
    graph = json.loads(result.stdout)
    packages = {p['id']: p for p in graph['packages']}
    nodes = {n['id']: n for n in graph['resolve']['nodes']}
    members = set(graph['workspace_members'])
    seen, pending = set(), list(members)
    while pending:
        identity = pending.pop()
        if identity not in seen:
            seen.add(identity)
            pending += [d['pkg'] for d in nodes[identity]['deps'] if any(k['kind'] in (None, 'build') for k in d['dep_kinds'])]
    return {identity: packages[identity] for identity in seen - members}


def generate(packages, stored, preamble=PREAMBLE):
    records, text, gaps = [], preamble, []
    for package in sorted(packages, key=lambda p: (p['name'], p['version'], p['id'])):
        try:
            notices = notices_of(package, stored)
        except ValueError as error:
            gaps.append(str(error))
            continue
        records.append({
            'name': package['name'], 'version': package['version'], 'declared_license': package['license'],
            'repository': package['repository'], 'source': package['source'],
            'notices': [{'path': path, 'sha256': hashlib.sha256(data).hexdigest(), 'retrieved_from': url}
                        for path, data, url in notices],
        })
        text += f"\n\n{'=' * 72}\n{package['name']} {package['version']}\n"
        text += f"Declared license: {package['license']}\nRepository: {package['repository']}\n"
        for path, data, _ in notices:
            text += f'\n\n--- {path} ---\n' + data.decode('utf-8').replace('\r\n', '\n').replace('\r', '\n')
    if gaps:
        raise ValueError('\n'.join(gaps))
    catalogue = {'targets': sorted(TARGETS), 'scope': SCOPE, 'packages': records}
    return {'DEPENDENCIES.json': (json.dumps(catalogue, indent=2) + '\n').encode(),
            'THIRD-PARTY-NOTICES.txt': text.encode()}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--check', action='store_true', help='fail if either file is stale, and write nothing')
    check = parser.parse_args().check
    try:
        packages = {}
        for target in sorted(TARGETS):
            packages.update(closure(target, offline=check))
        stored, embedded = supplements(RETRIEVED), {}
        for manifest in MODULES:
            module = closure('wasm32-unknown-unknown', offline=check, manifest=manifest)
            packages.update(module)
            crate = Path(manifest).parent.parent.as_posix()
            embedded[f'{crate}/THIRD-PARTY-NOTICES.txt'] = generate(
                module.values(), stored, MODULE_PREAMBLE)['THIRD-PARTY-NOTICES.txt']
        outputs = generate(packages.values(), stored) | embedded
    except (OSError, ValueError, KeyError) as error:
        sys.exit(f'Attribution error:\n{error}')
    stale = [name for name, data in outputs.items() if not (ROOT / name).is_file() or (ROOT / name).read_bytes() != data]
    if check and stale:
        sys.exit(f"Stale: {', '.join(stale)}. Refresh with `python3 tools/attribution.py`.")
    for name in stale:
        (ROOT / name).write_bytes(outputs[name])
    print(f'{len(packages)} packages have license terms. ' + (f"Wrote {', '.join(stale)}." if stale else 'The files are current.'))


if __name__ == '__main__':
    main()
