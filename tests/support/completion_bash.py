"""Press Tab in a real interactive bash with ob's generated completer, then
Enter, with ob a function that prints the arguments it receives.

Usage: completion_bash.py <bash> <script> <working dir> <line>...
HOME is the working directory. Prints a JSON array: for each line, the
arguments ob received, or null when the line did not run.
"""
import json
import os
import pty
import re
import select
import sys
import time

bash, script, cwd, lines = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4:]
pid, fd = pty.fork()
if pid == 0:
    os.chdir(cwd)
    os.environ.update(TERM="dumb", INPUTRC="/dev/null", HOME=cwd)
    os.execv(bash, [bash, "--norc", "--noprofile", "-i"])


def read(until=None, limit=5.0, quiet=0.3):
    """Read until `until` appears, or with none until the output is quiet."""
    out, end, seen = b"", time.time() + limit, until is None
    while time.time() < end:
        ready, _, _ = select.select([fd], [], [], 0.05)
        if ready:
            try:
                data = os.read(fd, 65536)
            except OSError:
                break
            if not data:
                break
            out += data
            if not seen and until in out.replace(b"\r", b""):
                seen = True
            if seen:
                end = min(end, time.time() + quiet)
        elif seen and out:
            end = min(end, time.time() + quiet)
    return out.decode(errors="replace").replace("\r", "")


read(b"$", 3.0)
os.write(
    fd,
    b"PS1='READY> '; source '%s'; "
    b"ob() { printf 'ARG<%%s>\\n' \"$@\"; echo DO''NE; }; echo SET''UP\n"
    % script.encode(),
)
read(b"SETUP\nREADY> ", 5.0, 0.0)
received = []
for line in lines:
    os.write(fd, line.encode() + b"\t")
    read(None, 3.0)
    os.write(fd, b"\n")
    out = read(b"\nREADY> ", 5.0, 0.0)
    if "DONE" in out:
        received.append(re.findall(r"^ARG<(.*)>$", out, re.M))
    else:
        received.append(None)
        os.write(fd, b"\x03")
        read(b"READY> ", 2.0)
os.kill(pid, 9)
print(json.dumps(received))
