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
    answers = [("Choose a kind:", "1"), ("Choose a form:", "1"), ("artifact (JSON):", "{}")]
elif mode == "one":
    # A menu with one choice says Enter takes it, and Enter does.
    args = ["add", "doc", "one", "--kind", "split@1"]
    answers = [("Choose a form: [1]", "")]
elif mode == "quiet":
    args = ["pull", "doc", "--check", "-q"]
    answers = [("Run it? [y/N]", "y"), ("token:", "test-secret")]
elif mode == "race":
    args = ["add", "doc", "api", "--kind", "test@1", "--data", "null"]
    answers = [("Replace source api? [y/N]", "y")]
else:
    args = ["add", "doc", "p", "--kind", "private@1", "--data", "null"]
    answers = [("token:", "test-secret"), ("Store this context for the checked source? [y/N]", "y")]

master, slave = pty.openpty()
env = dict(os.environ, OB_SOURCE_FIXTURE_ARGS=json.dumps(["ob", "source"] + args))
proc = subprocess.Popen([binary, "--exact", "source_cases::fixture_cli", "--nocapture", "--quiet"],
                        stdin=slave, stdout=slave, stderr=slave, env=env)
os.close(slave)
seen = b""
start = 0
deadline = time.monotonic() + 10
try:
    while time.monotonic() < deadline:
        if not select.select([master], [], [], 0.15)[0]:
            if proc.poll() is not None:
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
        raise AssertionError("source command did not complete the expected terminal dialogue")
    if mode == "choose":
        menu = seen.split(b"Choose a form:")[0]
        # The kind's forms, each with its own description, and no raw schema.
        if b"Embedded" not in menu or b"The document is the source. Nothing is fetched." not in menu:
            raise AssertionError("the form menu does not show the kind's titles and descriptions")
        if b"oneOf" in seen or b"Source data schema" in seen:
            raise AssertionError("the prompt printed the raw source-data schema")
    if mode == "context" and b"writeOnly" in seen:
        raise AssertionError("the context prompt printed the raw challenge schema")
    if mode == "quiet":
        # The questions, each with what it asks about, and nothing more.
        said = [line.strip() for line in seen.replace(b"\r\n", b"\n").split(b"\n") if line.strip()]
        said = [line for line in said if not line.startswith(b"running ")]
        if said != [
            b"Read the test description.",
            b"Run it? [y/N] y",
            b"private@1 asks for context for source p: A credential is needed.",
            b"token:",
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
    os.close(master)
    if proc.poll() is None:
        proc.kill()
        proc.wait()
