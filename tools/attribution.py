#!/usr/bin/env python3
"""Regenerate ob's third-party attribution inventory without network access.

This follows the SDK's tools/attribution.py, with one inventory for the binary.

* The inventory is the union of the six distribution targets' closures. Each is
  read with offline, locked Cargo metadata filtered to that target, with
  default features. Normal and build edges are followed, and edges that are
  only for development are not. ob itself is left out.
* A package's notices are its files, at any depth, whose names start with
  LICENSE, COPYING, COPYRIGHT, NOTICE, THIRD-PARTY or THIRD_PARTY, in any case,
  and a file named AUTHORS. That includes the notices of the evaluator module
  that openbindings-jsonata embeds.
* A Git package with no LICENSE or COPYING at its own root also takes the
  LICENSE, COPYING and NOTICE files at the root of its repository.
* A registry package with no notices takes its exact name and version's entries
  in attribution/retrieved/index.json. Each text is stored by SHA-256 with a URL
  pinned to a commit, which must be the commit the package records in its
  .cargo_vcs_info.json. This tool never fetches one.
* A package left with no notices is an error, so a new gap fails --check.
* SHA-256 covers the original bytes. The rendered text has LF line ends.

The two generated files are never inputs. This inventory does not cover the Rust
standard library and makes no claim that the texts satisfy any license. Fetch
sources first with `cargo fetch --locked`. --check writes nothing.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

from distribution import TARGETS

ROOT = Path(__file__).resolve().parents[1]
RETRIEVED = ROOT / 'tools/attribution/retrieved'
SCOPE = 'normal and build dependency closure with default features; development-only edges excluded'
PREAMBLE = (
    'ob third-party attribution\n\n'
    'This file retains the license and notice texts found for the dependency closure of ob on its '
    'distribution targets, including build dependencies conservatively. Declared license expressions '
    'are metadata, not a replacement for the reproduced terms.\n'
)
NOTICE = re.compile(r'(license|copying|copyright|notice|third[-_]party)|authors$', re.I)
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


def notices_of(package, stored):
    """Each notice as its path, its bytes and the URL it was retrieved from, if any."""
    source = Path(package['manifest_path']).resolve().parent
    origin = package['source'] or 'path'
    if not origin.startswith(('registry+', 'git+')):
        raise ValueError(f"unsupported source for {package['name']}: {origin}")
    paths = {p.relative_to(source).as_posix(): p for p in source.rglob('*') if p.is_file() and NOTICE.match(p.name)}
    if origin.startswith('git+') and not any(re.match('license|copying', path, re.I) for path in paths):
        paths.update({f'repository/{p.name}': p for p in repository_root(source).iterdir()
                      if p.is_file() and re.match('license|copying|notice', p.name, re.I)})
    notices = [(path, paths[path].read_bytes(), None) for path in sorted(paths)]
    notices = notices or retrieved(package, source, stored)
    if not notices:
        raise ValueError(f"no notice text for {package['name']} {package['version']}. Add its upstream text, pinned to "
                         'the commit it was published from, to tools/attribution/retrieved')
    return notices


def closure(target):
    result = subprocess.run(
        ['cargo', 'metadata', '--offline', '--locked', '--format-version', '1', '--filter-platform', target],
        cwd=ROOT, env=dict(os.environ, CARGO_NET_OFFLINE='true'), capture_output=True, text=True, encoding='utf-8')
    if result.returncode:
        raise ValueError(f'cargo metadata failed for {target}. Run `cargo fetch --locked` first.\n{result.stderr.rstrip()}')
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


def generate(packages, stored):
    records, text, gaps = [], PREAMBLE, []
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
            packages.update(closure(target))
        outputs = generate(packages.values(), supplements(RETRIEVED))
    except (OSError, ValueError, KeyError) as error:
        sys.exit(f'Attribution error:\n{error}')
    stale = [name for name, data in outputs.items() if not (ROOT / name).is_file() or (ROOT / name).read_bytes() != data]
    if check and stale:
        sys.exit(f"Stale: {', '.join(stale)}. Refresh with `python3 tools/attribution.py`.")
    for name in stale:
        (ROOT / name).write_bytes(outputs[name])
    print(f'{len(packages)} packages have notice text. ' + (f"Wrote {', '.join(stale)}." if stale else 'Both files are current.'))


if __name__ == '__main__':
    main()
