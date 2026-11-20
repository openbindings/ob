"""Drive the CLI on a pseudo-terminal and keep a transcript of the prompts."""
import json
import os
import pty
import select
import subprocess
import sys
import termios
import time

master, slave = pty.openpty()
child = subprocess.Popen(
    [sys.argv[1], "--exact", "service_cases::service_driver", "--nocapture", "--quiet"],
    stdin=slave, stderr=slave, stdout=subprocess.PIPE,
)
os.close(slave)
transcript = bytearray()
cursor = 0
deadline = time.monotonic() + 10
steps = json.loads(os.environ["OB_SERVICE_TTY_STEPS"])
try:
    for end, answer in steps:
        if end == "<paste until EOF>":
            while termios.tcgetattr(master)[3] & termios.ECHO:
                if time.monotonic() >= deadline:
                    raise RuntimeError("terminal echo was not disabled")
                time.sleep(0.01)
            os.write(master, answer.encode() + b"\n\x04")
            continue
        while transcript.find(end.encode(), cursor) < 0:
            ready, _, _ = select.select([master], [], [], max(0, deadline - time.monotonic()))
            if not ready:
                raise RuntimeError("prompt did not arrive")
            transcript.extend(os.read(master, 8192))
        cursor = transcript.index(end.encode(), cursor) + len(end.encode())
        os.write(master, answer.encode() + b"\n")
    while True:
        ready, _, _ = select.select([master], [], [], max(0, deadline - time.monotonic()))
        if not ready:
            raise RuntimeError("terminal did not close")
        try:
            data = os.read(master, 8192)
        except OSError:
            break
        if not data:
            break
        transcript.extend(data)
    out, _ = child.communicate(timeout=5)
    sys.stdout.buffer.write(out)
    sys.stderr.buffer.write(transcript.replace(b"\r\n", b"\n"))
    sys.exit(child.returncode)
finally:
    if child.poll() is None:
        child.kill()
        child.wait()
    os.close(master)
