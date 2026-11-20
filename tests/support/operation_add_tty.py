"""Exercise the author's terminal, including an edit racing a pending answer.

Run from the checkout with python3 tests/support/operation_add_tty.py target/release/ob.
No package dependencies. All scratch files stay under target/.
"""
import errno
import json
import os
from pathlib import Path
import pty
import select
import subprocess
import sys
import tempfile
import time


def read_tty(master):
    try:
        return os.read(master, 4096)
    except OSError as err:
        if err.errno == errno.EIO:  # Linux returns EIO at the end of a pty.
            return b""
        raise


def session(args, exchanges, expected, update=None):
    master, slave = pty.openpty()
    try:
        with subprocess.Popen(args, stdin=slave, stderr=slave, stdout=subprocess.PIPE) as process:
            seen = b""
            deadline = time.monotonic() + 10
            try:
                for prompt, reply in exchanges:
                    while not seen.endswith(prompt):
                        remaining = max(0, deadline - time.monotonic())
                        if not select.select([master], [], [], remaining)[0]:
                            raise AssertionError(f"timed out waiting for {prompt!r}: {seen!r}")
                        chunk = read_tty(master)
                        if not chunk:
                            raise AssertionError(f"terminal closed before {prompt!r}: {seen!r}")
                        seen += chunk
                    if update is not None:
                        update()
                        update = None
                    os.write(master, reply)
                output, _ = process.communicate(timeout=10)
            finally:
                if process.poll() is None:
                    process.kill()
            # Keep the slave open until its last output is drained on macOS.
            while select.select([master], [], [], 0)[0]:
                chunk = read_tty(master)
                if not chunk:
                    break
                seen += chunk
            assert process.returncode == expected, (args, process.returncode, seen, output)
            return seen, output
    finally:
        os.close(master)
        os.close(slave)


def main():
    ob = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory(dir="target") as work:
        doc = str(Path(work) / "tty.json")
        subprocess.run([ob, "init", doc], check=True, capture_output=True)
        op = [ob, "operation", "add", doc]
        ex = [ob, "operation", "example", "add", doc]
        prompts, _ = session([*op, "--alias", "get"], [(b"Operation key: ", b"read\n")], 0)
        assert b"added operation read" in prompts
        prompts, out = session(
            [*ex, "--input", "null", "-F", "json"],
            [(b"Example key: ", b"empty\n"), (b"Operation key or alias: ", b"get\n")], 0,
        )
        assert b"added example empty to read" in prompts
        assert json.loads(out)["locations"][0]["pointer"] == "/operations/read/examples/empty"
        print("PASS  missing names prompt on stderr, aliases resolve, stdout carries clean JSON")

        for args in [[*op, "--yes"], [*ex, "key", "--yes"], [*ex, "--input", "-"]]:
            prompts, out = session(args, [], 2)
            assert not out and b"required" in prompts and b"key: " not in prompts
        prompts, _ = session([*ex, "allGiven", "--operation", "read"], [], 0)
        assert b"added example allGiven" in prompts and b"Example key: " not in prompts
        before = Path(doc).read_bytes()
        prompts, _ = session(op, [(b"Operation key: ", b"\x04")], 2)
        assert b"ended before the answer" in prompts and Path(doc).read_bytes() == before
        print("PASS  --yes, a stdin value, all names supplied, and EOF at the prompt")

        def another_writer():
            subprocess.run([*op, "other"], check=True, capture_output=True)

        prompts, _ = session(op, [(b"Operation key: ", b"stale\n")], 3, update=another_writer)
        assert b"changed since it was read" in prompts
        ops = json.loads(Path(doc).read_bytes())["operations"]
        assert "other" in ops and "stale" not in ops
        print("PASS  a concurrent writer survives, stale edit exits 3")


if __name__ == "__main__":
    main()
