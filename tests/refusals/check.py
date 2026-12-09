"""Run the refusal catalog against the release binary and its focused Rust tests."""
import argparse
import hashlib
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from replay import CASES, HERE, replay, servers
from sites import ROOT, proof_digest, verify


def read_rows(file, key):
    rows = {}
    for raw in (HERE / file).read_text().splitlines():
        row = json.loads(raw)
        if row[key] in rows:
            raise ValueError(f'{file}: duplicate {row[key]}')
        rows[row[key]] = row
    return rows


def normalize(text):
    return re.sub(r'(?<=/contexts/)[a-f0-9]{64}', '<record>', text)


def check_cli(binary, key, witnesses):
    name, mode = key
    result = replay(binary, name, mode)
    for row_id, check in witnesses:
        if result['exit'] != check['exit']:
            raise AssertionError(f"{row_id}, {key}: expected exit {check['exit']}, got {result}")
        if 'terminalCode' in check:
            frames = [json.loads(line) for line in result['stdout'].splitlines()]
            if (not frames or frames[-1].get('kind') != 'error' or
                    frames[-1].get('error', {}).get('code') != check['terminalCode']):
                raise AssertionError(f'{row_id} lacks the terminal error frame for {key}')
        for field in ['cause', 'step']:
            stream, phrase = check[field]
            value = result[stream]
            output = normalize('\n'.join(value) if isinstance(value, list) else value)
            # Structured outputs may encode a quoted field or a line break.
            encoded = json.dumps(phrase, ensure_ascii=False)[1:-1]
            if not phrase or (phrase not in output and encoded not in output):
                raise AssertionError(f'{row_id}, {name} ({mode}): expected {field} on {stream}: {phrase!r}\n{output[:2000]}')


def run_cli(binary, catalog):
    jobs = defaultdict(list)
    for row_id, row in catalog.items():
        for witness in row.get('cli', []):
            key = (witness['case'], witness.get('mode', 'text'))
            if key[0] not in CASES:
                raise ValueError(f'{row_id}: unknown CLI case {key[0]}')
            jobs[key].append((row_id, witness))
    unused = CASES.keys() - {name for name, mode in jobs}
    if unused:
        raise AssertionError('CLI cases missing from the catalog: ' + ', '.join(sorted(unused)))
    failures = []
    with servers(), ThreadPoolExecutor(max_workers=6) as pool:
        running = [(key, pool.submit(check_cli, binary, key, witnesses)) for key, witnesses in jobs.items()]
        for key, future in running:
            try:
                future.result()
            except Exception as e:
                failures.append(f'{key}: {e}')
    if failures:
        raise AssertionError('\n'.join(failures))
    return len(jobs)


def run_units(catalog, env):
    names = set()
    for row in catalog.values():
        witnesses = row.get('unit', [])
        names.update([witnesses] if isinstance(witnesses, str) else witnesses)
    build = subprocess.run(
        ['cargo', 'test', '--offline', '--locked', '--release', '--lib', '--bin', 'ob',
         '--no-run', '--message-format=json'], cwd=ROOT, env=env, text=True,
        stdout=subprocess.PIPE, check=True)
    found = {}
    for line in build.stdout.splitlines():
        event = json.loads(line)
        if (event.get('reason') != 'compiler-artifact' or not event['profile']['test']
                or not event.get('executable')):
            continue
        binary = event['executable']
        listing = subprocess.check_output([binary, '--list'], cwd=ROOT, env=env, text=True)
        for test in listing.splitlines():
            name = test.removesuffix(': test')
            if name in names:
                found[name] = binary
    missing = names - found.keys()
    if missing:
        raise AssertionError('Rust witnesses absent from this build: ' + ', '.join(sorted(missing)))
    failures = []
    for name, binary in sorted(found.items()):
        result = subprocess.run([binary, '--exact', name], cwd=ROOT, env=env,
                                capture_output=True, text=True, timeout=120)
        if result.returncode or f'test {name} ... ok' not in result.stdout:
            failures.append(f'{name}: {result.stdout}\n{result.stderr}')
    if failures:
        raise AssertionError('\n'.join(failures))
    return len(names)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    catalog = read_rows('catalog.jsonl', 'id')
    verify(read_rows('sites.jsonl', 'site'), catalog)
    original = sorted(key for key, row in catalog.items() if not row.get('added'))
    if hashlib.sha256('\n'.join(original).encode()).hexdigest() != '62628939f65729315a4ef05896b3b4d44ea840ab7e46fe8c051a1c842348075d':
        raise AssertionError('one or more original refusal IDs are missing or changed')
    for key, row in catalog.items():
        if row.get('invariant') and proof_digest(row['sites']) != row.get('proofDigest'):
            raise AssertionError(f'{key}: review the reachability proof after the source change')
    cli = run_cli(binary, catalog)
    with tempfile.TemporaryDirectory() as config:
        count = run_units(catalog, {**os.environ, 'OB_CONFIG_DIR': config, 'CARGO_NET_OFFLINE': 'true',
                                    'OB_TEST_REFUSAL_PORTS': '1'})
    pending = [key for key, row in catalog.items() if not (row.get('cli') or row.get('unit') or row.get('invariant'))]
    if pending:
        raise AssertionError('Missing behavioral witnesses:\n' + '\n'.join(pending))
    print(f'{len(catalog)} rows, {cli} CLI scenarios, {count} focused Rust tests')


if __name__ == '__main__':
    main()
