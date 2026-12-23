#!/usr/bin/env python3
"""Compare an ordinary ob with one built with --cfg ob_runtime_trial.

    python3 -I -B compare_modes.py /abs/ordinary/ob /abs/enabled/ob /abs/empty-dir

The caller says which build is which, so a flag that was lost or leaked fails
here (REVIEW.md, "Ways the evidence could mislead", 1 and 4). Give it only two
local builds you trust. Standard library only, macOS or Linux.

MARKERS, the three runs that tell the builds apart:
  ordinary  exit 2, empty stdout, stderr starting "error: "
  enabled   exit 0, empty stderr, stdout an OBI that declares the operation named

SAME, the ordinary commands. Each has the exit status given here in both
builds, and stdout and stderr are the same bytes:
  help        --help, -h, help, a topic, and a command's page and summary
  version     --version
  completion  the script for each of the four shells
  validate    -F json of a good and an invalid document on standard input
  syntax      an unknown option, a trial group as a command, and a trial marker
              that is not the first argument

Every run starts in the empty directory with HOME and the config directories
naming paths in it that do not exist, NO_COLOR, and nothing else in the
environment. This script writes no file, and checks that ob left none there.

Exit 0: all held. 1: a mismatch. 2: the arguments cannot be used.
"""
import json
import os
import subprocess
import sys

LIMIT = 20
GOOD = b'{"openbindings":"0.2.0","operations":{"get":{}}}'
BAD = b'{"name":"not-an-obi"}'

# The arguments, and an operation that the enabled build's answer declares.
MARKERS = [
    (["--groups-trial", "state", "--", "runtime", "obi"], "recoverToolkit"),
    (["--groups-trial-export", "toolkit-obi"], "registerGroup"),
    (["--runtime-trial", "--obi", "runtime"], "countWords"),
]

# The arguments, standard input and the exit status.
SAME = [
    (["--help"], None, 0),
    (["-h"], None, 0),
    (["help"], None, 0),
    (["help", "output"], None, 0),
    (["validate", "--help"], None, 0),
    (["validate", "-h"], None, 0),
    (["--version"], None, 0),
    (["completion", "bash"], None, 0),
    (["completion", "zsh"], None, 0),
    (["completion", "fish"], None, 0),
    (["completion", "powershell"], None, 0),
    (["validate", "-", "-F", "json"], GOOD, 0),
    (["validate", "-", "-F", "json"], BAD, 1),
    (["--no-such-option"], None, 2),
    (["runtime", "obi"], None, 2),
    (["validate", "--groups-trial", "state", "--", "notes"], None, 2),
]
CONCLUSIONS = {GOOD: "conformant", BAD: "non-conformant"}


def unusable(message):
    print(f"error: {message}", file=sys.stderr)
    sys.exit(2)


def arguments(given):
    if len(given) != 3:
        unusable("needs the ordinary ob, the enabled ob and an empty directory")
    ordinary, enabled, work = given
    if not all(map(os.path.isabs, given)):
        unusable("each path must be absolute")
    for ob in (ordinary, enabled):
        if os.path.basename(ob) != "ob" or not os.path.isfile(ob) or not os.access(ob, os.X_OK):
            unusable(f"{ob} is not an executable file named ob")
    if os.path.samefile(ordinary, enabled):
        unusable("both paths are the same ob")
    if os.path.islink(work) or not os.path.isdir(work) or os.listdir(work):
        unusable(f"{work} is not an empty directory")
    return ordinary, enabled, work


def run(ob, work, args, document=None):
    """The exit status, stdout and stderr, or no status and why there is none."""
    env = {
        "HOME": os.path.join(work, "home"),
        "XDG_CONFIG_HOME": os.path.join(work, "xdg"),
        "OB_CONFIG_DIR": os.path.join(work, "config"),
        "NO_COLOR": "1",
    }
    given = {"stdin": subprocess.DEVNULL} if document is None else {"input": document}
    try:
        done = subprocess.run(
            [ob, *args], cwd=work, env=env, capture_output=True, timeout=LIMIT, **given
        )
    except (OSError, subprocess.TimeoutExpired) as why:
        return None, b"", str(why).encode()
    return done.returncode, done.stdout, done.stderr


def parsed(text):
    try:
        return json.loads(text)
    except ValueError:
        return None


def told(result):
    code, out, err = result
    return f"exit {code}, stdout {out[:80]!r}, stderr {err[:160]!r}"


def rejected(result):
    code, out, err = result
    return code == 2 and not out and err.startswith(b"error: ")


def accepted(result, operation):
    code, out, err = result
    obi = parsed(out)
    operations = obi.get("operations") if isinstance(obi, dict) else None
    return code == 0 and not err and isinstance(operations, dict) and operation in operations


def expected(result, document, status):
    """Whether a run is the answer meant, so that two alike failures do not pass."""
    code, out, err = result
    if status == 2:
        return rejected(result)
    if code != status or not out:
        return False
    if document is None:
        return not err
    report = parsed(out)
    entries = report.get("documents") if isinstance(report, dict) else None
    return (
        isinstance(entries, list)
        and len(entries) == 1
        and isinstance(entries[0], dict)
        and entries[0].get("conclusion") == CONCLUSIONS[document]
    )


def difference(ordinary, enabled):
    """The first part that differs, and where, or None."""
    if ordinary[0] != enabled[0]:
        return f"exit {ordinary[0]} ordinary, {enabled[0]} enabled"
    for name, one, other in zip(("stdout", "stderr"), ordinary[1:], enabled[1:]):
        if one != other:
            at = len(os.path.commonprefix([one, other]))
            shown = f"{one[at:at + 40]!r} ordinary, {other[at:at + 40]!r} enabled"
            return f"{name} differs at byte {at}: {shown}"
    return None


def main():
    ordinary, enabled, work = arguments(sys.argv[1:])
    failed = checks = 0

    def check(name, problem):
        nonlocal failed, checks
        checks += 1
        failed += problem is not None
        print(f"ok   {name}" if problem is None else f"FAIL {name}: {problem}")

    for args, operation in MARKERS:
        name = " ".join(args)
        result = run(ordinary, work, args)
        check(f"ordinary rejects {name}", None if rejected(result) else told(result))
        result = run(enabled, work, args)
        check(f"enabled accepts {name}", None if accepted(result, operation) else told(result))

    for args, document, status in SAME:
        name = f"same, exit {status}: {' '.join(args)}"
        if document is not None:
            name += f" ({CONCLUSIONS[document]})"
        one, other = (run(ob, work, args, document) for ob in (ordinary, enabled))
        problem = difference(one, other)
        if problem is None and not expected(one, document, status):
            problem = f"alike but not as expected: {told(one)}"
        check(name, problem)

    left = os.listdir(work)
    check("the directory is still empty", f"holds {sorted(left)}" if left else None)

    print(f"{checks - failed} of {checks} checks held")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
