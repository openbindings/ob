"""Run the refusal catalog against the release binary and its focused Rust tests."""
import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

from replay import CASES, HERE, replay, servers

ROOT = HERE.parents[1]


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


def stream_text(result, stream):
    value = result[stream]
    return normalize("\n".join(value) if isinstance(value, list) else value)


def check_witness(result, check, needs_hint):
    if result["exit"] != check["exit"]:
        return f"expected exit {check['exit']}, got {result['exit']}"
    if "terminalCode" in check:
        frames = [json.loads(line) for line in result["stdout"].splitlines()]
        if (not frames or frames[-1].get("kind") != "error" or
                frames[-1].get("error", {}).get("code") != check["terminalCode"]):
            return "missing terminal error frame"
    if "stderrCode" in check:
        try:
            report = json.loads(result["stderr"].splitlines()[-1])
        except (IndexError, ValueError):
            return "missing JSON error report at the end of stderr"
        if (not isinstance(report, dict) or report.get("formatVersion") != 1
                or report.get("code") != check["stderrCode"]):
            return f"wrong JSON error report: {report}"
        if "mayHaveTakenEffect" in check and report.get("mayHaveTakenEffect") is not check["mayHaveTakenEffect"]:
            return f"wrong mayHaveTakenEffect in JSON error report: {report}"
        for key, expected in check.get("report", {}).items():
            if key not in report or report[key] != expected:
                return f"expected {key} to be {expected!r}, got {report.get(key)!r}"
        diagnostic = report.get("diagnostic", {})
        for key, expected in check.get("diagnostic", {}).items():
            if key not in diagnostic or diagnostic[key] != expected:
                return f"expected diagnostic.{key} to be {expected!r}, got {diagnostic.get(key)!r}"
        for key in check.get("diagnosticAbsent", []):
            if key in diagnostic:
                return f"unexpected diagnostic.{key}: {diagnostic[key]!r}"
        if "problemBindings" in check:
            bindings = [problem.get("binding") for problem in report.get("problems", [])]
            if bindings != check["problemBindings"]:
                return f"expected problems for {check['problemBindings']!r}, got {bindings!r}"
        result = {**result, "message": report.get("message", ""),
                  "hints": report.get("hints", []), "details": report.get("details", [])}
    if "hintCount" in check:
        count = sum(line.startswith("hint: ") for line in result["stderr"].splitlines())
        if count != check["hintCount"]:
            return f"expected {check['hintCount']} hint lines on stderr, got {count}"
    for stream, phrase, count in check.get("occurrences", []):
        actual = stream_text(result, stream).count(phrase)
        if actual != count:
            return f"expected {count} instances of {phrase!r} on {stream}, got {actual}"
    for field in ("cause", "step"):
        if field == "step" and field not in check:
            continue
        stream, phrase = check[field]
        output = stream_text(result, stream)
        if needs_hint:
            lines = output.splitlines()
            if field == "step":
                output = "\n".join(line for line in lines if line.startswith("hint: "))
            else:
                output = "\n".join(line for line in lines if not line.startswith("hint: "))
        # Structured outputs may encode a quoted field.
        encoded = json.dumps(phrase, ensure_ascii=False)[1:-1]
        if phrase not in output and encoded not in output:
            return f"missing {field} on {stream}: {phrase!r}\n{output[:2000]}"
    for stream, phrase in check.get("contains", []):
        if phrase not in stream_text(result, stream):
            return f"missing {phrase!r} on {stream}"
    for stream, phrase in check.get("absent", []):
        if phrase in stream_text(result, stream):
            return f"unexpected {phrase!r} on {stream}"
    return None


def run_cli(binary, catalog, base):
    jobs = defaultdict(list)
    for row_id, row in catalog.items():
        for check in row.get("cli", []):
            key = check["case"], check.get("mode", "text")
            if key[0] not in CASES:
                raise ValueError(f"{row_id}: unknown CLI case {key[0]}")
            if "step" not in check and not row.get("disposition"):
                raise ValueError(f"{row_id}: missing recovery witness or disposition")
            needs_hint = check.get("hint", False)
            if needs_hint:
                cause = check["cause"][1]
                step = check["step"][1]
                if cause in step or step in cause:
                    raise ValueError(f"{row_id}: the cause and recovery overlap")
                if any(len(re.findall(r"[A-Za-z]+", phrase)) < 3 for phrase in (cause, step)):
                    raise ValueError(f"{row_id}: the cause and recovery must identify the refusal")
            jobs[key].append((row_id, check, needs_hint))
    unused = CASES.keys() - {name for name, mode in jobs}
    if unused:
        raise AssertionError("CLI cases missing from the catalog: " + ", ".join(sorted(unused)))
    failures = []
    rejected = defaultdict(list)
    with servers(), ThreadPoolExecutor(max_workers=6) as pool:
        running = [(key, pool.submit(replay, binary, *key)) for key in jobs]
        for key, future in running:
            result = future.result()
            for row_id, check, needs_hint in jobs[key]:
                problem = check_witness(result, check, needs_hint)
                if problem:
                    rejected[row_id].append(" / ".join(key))
                    if not base:
                        failures.append(f"{row_id}, {key}: {problem}")
    if base:
        for row_id, row in catalog.items():
            if not row.get("cli"):
                continue
            if row_id in rejected:
                print(f"FAIL on base | {row_id} | {', '.join(rejected[row_id])}")
            else:
                print(f"PASS on base | {row_id}")
                if row.get("baseMustFail"):
                    failures.append(f"{row_id}: all witnesses still pass on base")
    if failures:
        raise AssertionError("\n".join(failures))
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
    parser.add_argument("binary", type=Path)
    parser.add_argument("--base", action="store_true", help="record which CLI witnesses reject the base")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    catalog = read_rows("catalog.jsonl", "id")
    pending = [key for key, row in catalog.items() if not (row.get("cli") or row.get("unit") or row.get("invariant"))]
    if pending:
        raise AssertionError("Missing behavioral witnesses:\n" + "\n".join(pending))
    cli = run_cli(binary, catalog, args.base)
    if args.base:
        return
    with tempfile.TemporaryDirectory() as config:
        count = run_units(catalog, {**os.environ, 'OB_CONFIG_DIR': config, 'CARGO_NET_OFFLINE': 'true',
                                    'OB_TEST_REFUSAL_PORTS': '1'})
    print(f'{len(catalog)} rows, {cli} CLI scenarios, {count} focused Rust tests')


if __name__ == '__main__':
    main()
