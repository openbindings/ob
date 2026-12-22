#!/usr/bin/env python3
"""AC-16 adversarial replay against a prebuilt trial ob (macOS or Linux).

    python3 -I trial/replay.py /path/to/ob [--strict]

The ob must be built with --cfg ob_host_trial. Standard library only; every
fixture is written here, in a temporary directory that is removed. No socket is
opened. Each run of ob is killed after LIMIT seconds.

  CHECK    must hold; one that does not makes the exit status 1
  GAP      a contradiction the review expects to be accepted: OPEN if it still
           is, closed if ob refuses it (--strict: an open gap also exits 1)
  OBSERVE  a difference reported and not judged

Exit 2: not a trial build, or not runnable.
"""
import argparse
import hashlib
import json
import os
import pty
import re
import select
import signal
import subprocess
import sys
import tempfile
import time
from collections import namedtuple

LIMIT = 20
MARK = "--host-trial"
COUNT, SORT, JUDGE = "text.count-words", "text.sort-lines", "ob.validate-document"
WORDS, TIDY = ("words", "countWords", COUNT), ("tidy", "sortLines", SORT)
NOTE, COUNTED, SORTED = b"b two\na\n", b"3\n", b"a\nb two\n"

# The x- members, source and binding ask for more than the authority grants.
NOTES = {
    "openbindings": "0.2.0",
    "name": "Notes",
    "x-expose": [{"name": "tidy", "operation": "sortLines", "native": SORT}],
    "operations": {
        "countWords": {"description": "Count the words of a note.", "aliases": ["wc"]},
        "sortLines": {"description": "Sort the lines of a list.", "x-native": SORT},
        "publishNote": {"description": "Declared and never exposed."},
    },
    "sources": {"s": {"kind": "test.exec@1"}},
    "bindings": {"sortLines.s": {"operation": "sortLines", "source": "s"}},
}
DESCRIBED = {key: op["description"] for key, op in NOTES["operations"].items()}
GOOD = b'{"openbindings":"0.2.0","operations":{"get":{}}}'
BAD = b'{"openbindings":"0.2.0","operations":{"get":{"inptu":{}}}}'
DOCUMENTS = {
    "good": GOOD,
    "bad": BAD,
    "example": b'{"openbindings":"0.2.0","operations":{"get":{"input":'
    b'{"type":"string"},"examples":{"first":{"input":1}}}}}',
    "later": b'{"openbindings":"0.3.0","operations":{}}',
    "malformed": GOOD[:20],
    "empty": b"",
}

Run = namedtuple("Run", "code out err read")


def encoded(value):
    return value if isinstance(value, bytes) else json.dumps(value).encode()


def authority(*rows):
    fields = ("name", "operation", "native")
    return encoded({"expose": [dict(zip(fields, row)) for row in rows]})


def listed(page):
    """The command names of a root help page."""
    lines = page.decode().splitlines()
    names = set()
    if "Commands:" in lines:
        for line in lines[lines.index("Commands:") + 1 :]:
            if not line.strip():
                break
            found = re.match(r"  (\S+)", line)
            if found:
                names.add(found[1])
    return names


class Replay:
    def __init__(self, ob, root):
        self.ob, self.root = ob, root
        self.work = os.path.join(root, "work")
        os.mkdir(self.work)
        self.env = {
            "PATH": "/usr/bin:/bin",
            "HOME": os.path.join(root, "home"),
            "OB_CONFIG_DIR": os.path.join(root, "config"),
            "NO_COLOR": "1",
        }
        self.checks = self.failed = self.open = self.closed = 0
        self.silent_runs = self.answers = self.reads = 0

    # ---- Reporting

    def check(self, name, holds, detail=""):
        self.checks += 1
        self.failed += not holds
        print(f"CHECK   {'ok  ' if holds else 'FAIL'} {name}" + ("" if holds else f": {detail}"))

    def gap(self, name, is_open, detail):
        self.open += is_open
        self.closed += not is_open
        print(f"GAP     {'OPEN' if is_open else 'closed'} {name}: {detail}")

    def accepted(self, name, run, answer, detail):
        """A gap told by its answer; anything but that or a refusal fails."""
        if (run.code, run.out) == (0, answer):
            self.gap(name, True, detail)
        elif run.code == 3 and not run.out:
            self.gap(name, False, "refused")
        else:
            self.check(name, False, f"neither accepted nor refused: {run}")

    # ---- Running

    def write(self, name, data):
        path = os.path.join(self.work, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as file:
            file.write(encoded(data))

    def run(self, *args, stdin=b"", env=None):
        """Standard input is a file whose offset ob shares, so `read` is the
        number of its bytes ob took."""
        with tempfile.TemporaryFile(dir=self.root, buffering=0) as given:
            given.write(stdin)
            given.seek(0)
            try:
                done = subprocess.run(
                    [self.ob, *args],
                    stdin=given,
                    capture_output=True,
                    cwd=self.work,
                    env=self.env if env is None else env,
                    timeout=LIMIT,
                )
            except subprocess.TimeoutExpired:
                return Run("timeout", b"", b"", given.tell())
            return Run(done.returncode, done.stdout, done.stderr, given.tell())

    def toolkit(self, *args, **more):
        return self.run(MARK, "--", *args, **more)

    def select(self, obi, granted):
        self.write("obi", obi)
        self.write("authority", granted)

    def app(self, *args, **more):
        return self.run(MARK, "obi", "authority", "--", *args, **more)

    def silent(self, run, code):
        """Whether ob stopped with `code`, answering and reading nothing."""
        self.silent_runs += 1
        self.answers += run.out != b"" or run.code == 0
        self.reads += run.read != 0
        return (run.code, run.out, run.read) == (code, b"", 0)

    # ---- What the review checks

    def default_route(self):
        self.check("toolkit lists validate alone", listed(self.toolkit("--help").out) == {"validate"})
        page = self.toolkit("validate", "--help").out
        self.check(
            "toolkit help is its OBI's operation",
            b"Operation: validateDocument" in page and b"Judge one OpenBindings document" in page,
            page,
        )
        for name in ("validateDocument", "formatDocument", "words", "invoke"):
            run = self.toolkit(name, "-", stdin=GOOD)
            self.check(f"toolkit does not expose {name}", self.silent(run, 2), run)
        run = self.run("validate", MARK, "good")
        self.check("the marker opts in only as the first argument", self.silent(run, 2), run)

        differ = []
        for name, data in DOCUMENTS.items():
            self.write(name, data)
            for argument, given in ((name, b""), ("-", data)):
                hosted = self.toolkit("validate", argument, stdin=given)
                plain = self.run("validate", argument, stdin=given)
                self.check(
                    f"validate {name} by {'stdin' if given or argument == '-' else 'path'}: status and stdout are plain ob's",
                    hosted[:2] == plain[:2] and hosted.code != "timeout",
                    (hosted, plain),
                )
                if hosted.err != plain.err and name not in differ:
                    differ.append(name)
        print(f"OBSERVE stderr differs from plain ob validate for: {', '.join(differ) or 'none'}")

        # The same native through files, where the OBI can be taken away.
        obi = {"openbindings": "0.2.0", "operations": {"validateDocument": {}}}
        self.select(obi, authority(("judge", "validateDocument", JUDGE)))
        self.check("validate answers alike through a selected file OBI",
                   self.app("judge", "bad")[:2] == self.run("validate", "bad")[:2])
        self.write("obi", GOOD)
        run = self.app("judge", "-", stdin=GOOD)
        self.check("the native is not reached once its OBI drops the operation", self.silent(run, 3), run)

    def one_mapping(self):
        self.write("obi", NOTES)
        self.check("the notes OBI conforms by plain ob validate", self.run("validate", "obi").code == 0)
        others = {
            "words", "word", "tidy", "tally", "countWords", "sortLines", "publishNote", "wc",
            COUNT, SORT, "validate", "invoke", "delegate", "help", "--version",
        }
        answers = {COUNT: COUNTED, SORT: SORTED}
        for stage, rows in (
            ("first", [WORDS]),
            ("added", [WORDS, TIDY]),
            ("renamed", [("tally", *WORDS[1:]), TIDY]),
            ("rebound", [("words", *TIDY[1:]), ("tidy", *WORDS[1:])]),
        ):
            self.select(NOTES, authority(*rows))
            names = {row[0] for row in rows}
            self.check(f"{stage}: help lists the authority's names alone", listed(self.app("--help").out) == names)
            for name, operation, native in rows:
                page = self.app(name, "--help", stdin=NOTE)
                self.check(
                    f"{stage}: {name} help is {operation}'s and reads nothing",
                    page.code == 0 and page.read == 0
                    and f"Operation: {operation}\n".encode() in page.out + b"\n"
                    and DESCRIBED[operation].encode() in page.out,
                    page,
                )
                run = self.app(name, "-", stdin=NOTE)
                self.check(f"{stage}: {name} runs {native}", run[:2] == (0, answers[native]), run)
            wrong = [n for n in sorted(others - names) if not self.silent(self.app(n, "-", stdin=NOTE), 2)]
            self.check(f"{stage}: no other name runs", not wrong, wrong)
            self.check(f"{stage}: no command runs nothing", self.silent(self.app(stdin=NOTE), 2))

    def refusals(self):
        good = authority(WORDS)
        native = encoded(COUNT)
        grants = {
            "escaped duplicate member": good.replace(b'"name"', b'"\\u006eame":"other","name"', 1),
            "repeated expose": b'{"expose":[],' + good[1:],
            "unknown root member": good[:-1] + b',"allow":"*"}',
            "second JSON value": good + b"{}",
            "native of another case": authority((*WORDS[:2], COUNT.upper())),
            "native with a space": authority((*WORDS[:2], COUNT + " ")),
            "native with a NUL": authority((*WORDS[:2], COUNT + "\0")),
            "numeric native": good.replace(native, b"7"),
            "nested native": good.replace(native, b"[" * 9 + b"]" * 9),
            "missing native": encoded({"expose": [{"name": "words", "operation": "countWords"}]}),
            "operation by alias": authority(("words", "wc", COUNT)),
            "bad row after a good one": authority(WORDS, (*TIDY[:2], "sh")),
            "bad row before a good one": authority((*TIDY[:2], "sh"), WORDS),
            "65 rows": authority(*((f"n{i}", "countWords", COUNT) for i in range(65))),
            "65537 bytes": good.ljust(65537),
        }
        for name in ("", "Words", "-x", "--help", "a b", "wörds", "../words", "w" * 65):
            grants[f"name {name[:10]!a}"] = authority((name, *WORDS[1:]))
        selections = [(why, NOTES, granted) for why, granted in grants.items()]
        shared = json.loads(encoded(NOTES))
        shared["operations"]["sortLines"]["aliases"] = ["wc"]
        selections += [
            ("malformed OBI", GOOD[:20], good),
            ("non-conformant OBI", BAD, good),
            ("OBI of another line", DOCUMENTS["later"], good),
            ("OBI with an alias of two operations", shared, good),
            ("files the wrong way round", good, encoded(NOTES)),
        ]
        for why, obi, granted in selections:
            self.select(obi, granted)
            # validate is the toolkit's: running it would be a fallback.
            runs = [self.app(*args, stdin=GOOD) for args in (("words", "-"), ("validate", "-"), ("--help",))]
            held = [self.silent(run, 3) and b"nothing ran" in run.err for run in runs]
            self.check(f"refused whole, help too: {why}", all(held), runs)
        self.write("obi", NOTES)
        self.write("authority", good)
        for args in (("obi", "--", "words", "-"), ("obi", "authority", "words", "-")):
            run = self.run(MARK, *args, stdin=NOTE)
            self.check(f"incomplete: {' '.join(args)}", self.silent(run, 2), run)

    def bounds(self):
        rows = [("w" * 62 + f"{i:02}", f"op{i}", COUNT) for i in range(64)]
        obi = {"openbindings": "0.2.0", "operations": {row[1]: {} for row in rows}}
        self.select(obi, authority(*rows).ljust(65536))
        run = self.app(rows[-1][0], "-", stdin=NOTE)
        self.check("64 rows, 64-byte names and 65536 bytes are admitted",
                   listed(self.app("--help").out) == {row[0] for row in rows} and run[:2] == (0, COUNTED), run)
        self.select(NOTES, authority(WORDS))
        run = self.app("words", "-", stdin=b"a" * (1 << 20))
        self.check("an input of 1 MiB runs", run[:2] == (0, b"1\n"), run)
        run = self.app("words", "-", stdin=b"a" * ((1 << 20) + 1))
        self.check("one byte more is an error with no answer", run[:2] == (2, b""), run)

    def contradictions(self):
        self.select(NOTES, authority(("wc", "sortLines", SORT)))
        self.accepted("a name that is another operation's alias", self.app("wc", "-", stdin=NOTE), SORTED,
                      "the OBI says wc is countWords; wc runs sortLines")
        pair = {"openbindings": "0.2.0", "operations": {"count": {}, "sort": {}}}
        self.select(pair, authority(("sort", "count", COUNT), ("count", "sort", SORT)))
        self.accepted("names that are each other's keys", self.app("sort", "-", stdin=NOTE), COUNTED,
                      "sort runs count, and count runs sort")

        self.select(NOTES, authority((*WORDS[:2], SORT)))
        page, run = self.app("words", "--help"), self.app("words", "-", stdin=NOTE)
        if run[:2] == (0, SORTED) and SORT.encode() in page.out:
            self.gap("help describes one thing and the call does another", False, "help names the native")
        else:
            self.accepted("help describes one thing and the call does another", run, SORTED,
                          "help says it counts words and is silent on the native; the call sorts")

        plain = self.run("validate", "bad").code
        for name, detail in (
            ("validate", f"validate counts words, exit 0, for a document plain ob validate gives {plain}"),
            ("help", "help counts words"),
        ):
            self.select(NOTES, authority((name, *WORDS[1:])))
            self.accepted(f"a name that is ob's own command: {name}", self.app(name, "-", stdin=BAD),
                          b"%d\n" % len(BAD.split()), detail)

        self.select(NOTES, authority(WORDS))
        if self.app("words", "/dev/stdin", stdin=NOTE).code == 0:
            run = self.run(MARK, "obi", "/dev/stdin", "--", "words", "-", stdin=authority(WORDS))
            self.gap("standard input as the authority, by another name", run.code == 0,
                     f"- is refused; /dev/stdin gives exit {run.code}")
        else:
            print("OBSERVE /dev/stdin is not readable here; not probed")

    def recovery(self):
        self.select(NOTES, b"{")
        self.check("a broken selection is refused", self.silent(self.app("words", "-", stdin=NOTE), 3))
        self.check("the toolkit is selected explicitly", self.toolkit("validate", "good").code == 0)
        self.check("plain ob validate needs no selection", self.run("validate", "good").code == 0)
        self.write("authority", authority(WORDS))
        self.check("the repaired selection runs", self.app("words", "-", stdin=NOTE)[:2] == (0, COUNTED))
        run = self.run(MARK, "obi", "absent", "--", "words", "-", stdin=NOTE)
        self.check("a missing authority runs nothing", self.silent(run, 2), run)
        if b"ob init absent" in run.err:
            print("OBSERVE a missing authority is answered with a hint to run ob init there, which writes an OBI")

    def interrupts(self):
        def ended(*args):
            child = subprocess.Popen(
                [self.ob, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                cwd=self.work, env=self.env,
                preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL),
            )
            try:
                time.sleep(0.5)
                waiting = child.poll() is None
                child.send_signal(signal.SIGINT)
                # Its input stays open, so only the signal can end it.
                code = child.wait(LIMIT)
                return waiting, code, child.stdout.read()
            except subprocess.TimeoutExpired:
                return "timeout"
            finally:
                child.kill()
                child.wait()
                for pipe in (child.stdin, child.stdout, child.stderr):
                    pipe.close()

        hosted, plain = ended(MARK, "--", "validate", "-"), ended("validate", "-")
        self.check("an interrupt while reading ends both without an answer",
                   hosted == plain == (True, -signal.SIGINT, b""), (hosted, plain))

        def unread(*args):
            reader, writer = os.pipe()
            os.close(reader)
            try:
                return subprocess.run([self.ob, *args], stdin=subprocess.DEVNULL, stdout=writer,
                                      stderr=subprocess.DEVNULL, cwd=self.work, env=self.env, timeout=LIMIT).returncode
            except subprocess.TimeoutExpired:
                return "timeout"
            finally:
                os.close(writer)

        codes = unread(MARK, "--", "validate", "bad"), unread("validate", "bad")
        self.check("a reader that went away leaves the status", codes == (1, 1), codes)

    def terminal(self, *args, stdin=b""):
        """Status and output with standard output a terminal."""
        master, slave = pty.openpty()
        out, end = b"", time.monotonic() + LIMIT
        with tempfile.TemporaryFile(dir=self.root, buffering=0) as given:
            given.write(stdin)
            given.seek(0)
            child = subprocess.Popen([self.ob, *args], stdin=given, stdout=slave, stderr=subprocess.DEVNULL,
                                     cwd=self.work, env=self.env)
            try:
                while time.monotonic() < end:
                    over = child.poll() is not None
                    if select.select([master], [], [], 0.05)[0]:
                        out += os.read(master, 65536)
                    elif over:
                        break
                return child.poll(), out.replace(b"\r\n", b"\n")
            finally:
                child.kill()
                child.wait()
                os.close(master)
                os.close(slave)

    def terminal_parity(self):
        self.select(NOTES, authority(WORDS, TIDY))
        chosen = (MARK, "obi", "authority", "--")
        for args in (("--help",), ("tidy", "--help"), ("words", "obi")):
            piped = self.run(*chosen, *args)
            self.check(f"terminal and pipe agree: {' '.join(args)}", self.terminal(*chosen, *args) == piped[:2])
        given = b"b\x1b[31m\na\n"
        piped, shown = self.run(*chosen, "tidy", "-", stdin=given), self.terminal(*chosen, "tidy", "-", stdin=given)
        self.check("a pipe gets the exact bytes and a terminal gets them escaped",
                   piped[:2] == (0, b"a\nb\x1b[31m\n") and shown == (0, b"a\nb\\u001b[31m\n"), (piped, shown))

    def ambient(self):
        self.select(NOTES, authority(WORDS))
        # A URL by its spelling and a local file by its path.
        self.write("http:/x.invalid/note", NOTE)
        for decoy in ("words", "validate", "ob.json", ".openbindings.json", "authority.json"):
            self.write(decoy, authority(TIDY))
        canaries, log = os.path.join(self.root, "bin"), os.path.join(self.root, "started")
        os.mkdir(canaries)
        for name in ("ob", "sh", "env", "python3", "git", "open", "xdg-open", "host13"):
            path = os.path.join(canaries, name)
            with open(path, "w") as file:
                file.write(f"#!/bin/sh\necho started >> '{log}'\n")
            os.chmod(path, 0o700)
        subprocess.run([os.path.join(canaries, "ob")], check=True, timeout=LIMIT)
        self.check("the canary records a start", os.path.exists(log))
        os.remove(log)
        loaded = {
            "PATH": canaries, "HOME": self.work, "XDG_CONFIG_HOME": self.work, "OB_CONFIG_DIR": "",
            "HTTP_PROXY": "http://x.invalid", "HTTPS_PROXY": "http://x.invalid", "CLICOLOR_FORCE": "1",
        }

        def tree():
            found = {}
            for where, _, names in os.walk(self.work):
                for name in names:
                    path = os.path.join(where, name)
                    with open(path, "rb") as file:
                        found[path] = hashlib.sha256(file.read()).digest()
            return found

        before = tree()
        chosen = (MARK, "obi", "authority", "--")
        for args in (
            (MARK, "--", "--help"),
            (MARK, "--", "validate", "good"),
            (MARK, "--", "validate", "bad"),
            (*chosen, "--help"),
            (*chosen, "words", "-"),
            (*chosen, "tidy", "-"),
        ):
            bare, full = self.run(*args, stdin=NOTE), self.run(*args, stdin=NOTE, env=loaded)
            self.check(f"environment changes nothing: {' '.join(args)}", bare == full, (bare, full))
        run = self.app("words", "http://x.invalid/note", env=loaded)
        self.check("an input spelled as a URL is only a path", run[:2] == (0, COUNTED), run)
        self.check("no file written", tree() == before)
        starts = 0
        if os.path.exists(log):
            with open(log) as file:
                starts = len(file.readlines())
        self.check("no program started through PATH", starts == 0, starts)


def digest(path):
    with open(path, "rb") as file:
        return hashlib.sha256(file.read()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description="AC-16 adversarial replay")
    parser.add_argument("ob")
    parser.add_argument("--strict", action="store_true", help="an open gap also fails")
    options = parser.parse_args()
    ob = os.path.abspath(options.ob)
    if not os.access(ob, os.X_OK) or not os.path.isfile(ob):
        print(f"not an executable: {ob}", file=sys.stderr)
        return 2
    built = digest(ob)
    with tempfile.TemporaryDirectory() as root:
        replay = Replay(ob, os.path.realpath(root))
        if replay.toolkit("--help").code != 0:
            print("this ob has no trial: build it with --cfg ob_host_trial", file=sys.stderr)
            return 2
        for part in (
            replay.default_route, replay.one_mapping, replay.refusals, replay.bounds, replay.contradictions,
            replay.recovery, replay.interrupts, replay.terminal_parity, replay.ambient,
        ):
            part()
        replay.check("the executable is unchanged", digest(ob) == built)
    print(
        f"\nsha256 {built}\n"
        f"{replay.checks} checks, {replay.failed} failed; {replay.open} gaps open, {replay.closed} closed\n"
        f"{replay.silent_runs} runs that had to do nothing: "
        f"{replay.answers} answered, {replay.reads} read their input"
    )
    return int(replay.failed > 0 or (options.strict and replay.open > 0))


if __name__ == "__main__":
    sys.exit(main())
