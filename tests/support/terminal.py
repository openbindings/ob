"""Drive the source test provider through an actual terminal, including echo control."""
import errno
import json
import os
from pathlib import Path
import pty
import select
import subprocess
import sys
import time

binary, mode = sys.argv[1:]
if mode == "choose":
    args = ["add", "doc", "api"]
    answers = [("Choose a kind:", "1"), ("Choose a form:", "1"), ("artifact (JSON, or @FILE):", "{}")]
elif mode == "one":
    # A menu with one choice says Enter takes it, and Enter does.
    args = ["add", "doc", "one", "--kind", "split@1"]
    answers = [("Choose a form: [1]", "")]
elif mode == "again":
    # An answer ob cannot use is asked for again, never ending the command,
    # and alternatives with no title are no menu: the value is asked for.
    # A JSON value may be given as @FILE, read as --data @FILE is; a secret
    # is only typed.
    args = ["add", "doc", "api", "--kind", "forms@1"]
    document, note = "The document (JSON, or @FILE):", "note (JSON, or @FILE):"
    answers = [
        ("Choose a form:", "9"),
        ("  choose 1 to 2\r\nChoose a form:", "Embedded"),
        (document, "@"),
        ("  The document takes a JSON value; enter it again\r\n" + document, "api.json"),
        ("  The document takes a JSON value; enter it again\r\n" + document, "@none.json"),
        ("  The document file none.json does not exist\r\nhint: give the path of an existing file\r\n" + document, "@."),
        ("  cannot read .: it is a directory\r\nhint: give the path of a readable file\r\n" + document, "@text"),
        ("  The document file text is not JSON: ", "@big"),
        ("  The document file big exceeds the admission limit of 72 MiB (75,497,472 bytes)\r\nhint: ob help documents gives the limits\r\n" + document, "@other.json"),
        ("enter it again\r\n" + document, "@api.json"),
        ("Supply note? [y/N]", "y"),
        (note, '"long"'),
        ("  note fails the kind's schema: the string is longer than 3 characters; enter it again\r\n" + note, '"@x"'),
        ("Supply secret? [y/N]", "y"),
        ("secret (JSON):", "@api.json"),
        ("  secret takes a JSON value; enter it again\r\nsecret (JSON):", "12345"),
        ("enter it again\r\nsecret (JSON):", "7"),
    ]
elif mode == "whole":
    # Context is asked for as ob invoke asks: whole where its alternatives
    # have no title, and again where the challenge's schema rejects it.
    args = ["add", "doc", "p", "--kind", "alts@1", "--data", "null"]
    ask = "context (JSON object; not echoed):"
    answers = [
        (ask, "test-secret"),
        ("; enter it again\r\n  " + ask, '{"x":"test-secret"}'),
        ("; enter it again\r\n  " + ask, '{"token":"test-secret"}'),
        ("Store this for p in ", ""),
    ]
elif mode == "quiet":
    args = ["pull", "doc", "--check", "-q"]
    answers = [("Run it? [y/N]", "y"), ("token (not echoed):", "test-secret")]
elif mode == "paste":
    # Pasted context, ended with Ctrl-D: nothing of it is echoed.
    args = ["add", "doc", "p", "--kind", "private@1", "--data", "null", "--context", "-"]
    answers = [
        ("reading the context object from the terminal, not echoed; end with Ctrl-D", '{"token":"test-secret"}\n\x04'),
    ]
elif mode == "race":
    args = ["add", "doc", "api", "--kind", "test@1", "--data", "null"]
    answers = [("Replace source api? [y/N]", "y")]
else:
    args = ["add", "doc", "p", "--kind", "private@1", "--data", "null"]
    answers = [("token (not echoed):", "test-secret"), ("Store this for p in ", "y")]

master, slave = pty.openpty()
env = dict(os.environ, OB_SOURCE_FIXTURE_ARGS=json.dumps(["ob", "source"] + args))
proc = subprocess.Popen([binary, "--exact", "source_cases::fixture_cli", "--nocapture", "--quiet"],
                        stdin=slave, stdout=slave, stderr=slave, env=env)
# This copy of the terminal stays open until the command has exited: on macOS
# the last close of a terminal's child side discards output not yet read here.
seen = b""
start = 0
deadline = time.monotonic() + 10
try:
    while time.monotonic() < deadline:
        # The exit is looked at first, so output written just before it is
        # still read.
        exited = proc.poll() is not None
        if not select.select([master], [], [], 0 if exited else 0.15)[0]:
            if exited:
                break
            continue
        try:
            part = os.read(master, 8192)
        except OSError as err:
            if err.errno == errno.EIO:
                break
            raise
        if not part:
            break
        seen += part
        if answers and answers[0][0].encode() in seen[start:]:
            _, answer = answers.pop(0)
            if mode == "race":
                Path("doc").write_bytes(Path("concurrent").read_bytes())
            os.write(master, answer.encode() + b"\n")
            start = len(seen)
    if answers or proc.wait(timeout=2) != (3 if mode == "race" else 0):
        raise AssertionError(f"source command did not complete the expected terminal dialogue: {seen!r}")
    if mode == "choose":
        menu = seen.split(b"Choose a form:")[0]
        # The kind's forms, each with its own description, and no raw schema.
        if b"Embedded" not in menu or b"The document is the source. Nothing is fetched." not in menu:
            raise AssertionError("the form menu does not show the kind's titles and descriptions")
        if b"oneOf" in seen or b"Source data schema" in seen:
            raise AssertionError("the prompt printed the raw source-data schema")
    if mode == "again":
        if b"JSON value\r\n  " in seen:
            raise AssertionError("untitled alternatives were offered as a menu")
        if b"The document fails the kind's schema: " not in seen:
            raise AssertionError("the answer was not checked against its schema")
        if b"12345" in seen:
            raise AssertionError("a secret answer was repeated")
    if mode == "whole":
        if b"1) " in seen:
            raise AssertionError("untitled alternatives were offered as a menu")
        if b"  the context fails the challenge's schema: " not in seen:
            raise AssertionError("the answer was not checked against the challenge's schema")
    if mode == "context" and b"writeOnly" in seen:
        raise AssertionError("the context prompt printed the raw challenge schema")
    if mode == "quiet":
        # The questions, each with what it asks about, and nothing more.
        said = [line.strip() for line in seen.replace(b"\r\n", b"\n").split(b"\n") if line.strip()]
        said = [line for line in said if not line.startswith(b"running ")]
        if said != [
            b"exec@1 (built in) says of its pull of source e: Read the test description.",
            b"Run it? [y/N] y",
            b"private@1 asks for context for source p: A credential is needed.",
            b"token (not echoed):",
        ]:
            raise AssertionError(f"-q printed more or less than its questions: {said}")
    # The file as given, what was not done, the code (choice 76) and the way
    # on (e2e6-ci F7).
    if mode == "race" and (
        b"error: doc changed after ob read it; nothing was written (ERR_DOCUMENT_CHANGED)" not in seen
        or b"hint: run the same command again to start from the file as it is now" not in seen
    ):
        raise AssertionError("source command did not report the concurrent edit")
    if b"test-secret" in seen:
        raise AssertionError("context was echoed in terminal output")
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait()
    os.close(slave)
    os.close(master)
