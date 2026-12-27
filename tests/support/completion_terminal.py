"""Press Tab in a real interactive zsh, with ob's generated completer.

Usage: completion_terminal.py <dir holding _ob> <working dir> <line>...
Prints a JSON array: for each line, what the terminal showed after Tab.
"""
import json
import os
import pty
import re
import select
import sys
import time

functions, cwd, lines = sys.argv[1], sys.argv[2], sys.argv[3:]
pid, fd = pty.fork()
if pid == 0:
    os.chdir(cwd)
    os.environ["TERM"] = "dumb"
    os.execvp("zsh", ["zsh", "-f", "-i"])


def read(until, limit=10.0):
    """Read until `until` appears in the output, then until it is quiet."""
    out, end, seen = b"", time.time() + limit, False
    while time.time() < end:
        ready, _, _ = select.select([fd], [], [], 0.1)
        if ready:
            try:
                data = os.read(fd, 65536)
            except OSError:
                break
            if not data:
                break
            out += data
            if not seen and until in out:
                seen, end = True, time.time() + 0.5
            elif seen:
                end = time.time() + 0.5
    return re.sub(r"\x1b\[[0-9;?]*[a-zA-Z]", "", out.decode(errors="replace")).replace("\r", "")


read(b"%", 3.0)
setup = (
    "PS1='READY> '; fpath=(%s $fpath); autoload -U compinit; compinit -u -D; "
    # A second way to match, which zsh tries where the first finds nothing.
    "zstyle ':completion:*' matcher-list '' 'm:{a-zA-Z}={A-Za-z}'; "
    "zstyle ':completion:*' menu no; zstyle ':completion:*' list-prompt ''; "
    "zstyle ':completion:*:descriptions' format '[%%d]'; LISTMAX=500; "
    "ob() { :; }; compdef _ob ob; print -r -- SET''UP\n" % functions
)
os.write(fd, setup.encode())
read(b"SETUP")
shown = []
for line in lines:
    # Tab twice lists the matches when the first Tab only inserts a prefix.
    os.write(fd, line.encode() + b"\t")
    first = read(line.encode()[-1:], 3.0)
    os.write(fd, b"\t")
    shown.append(first + read(b"", 1.5))
    os.write(fd, b"\x03")
    read(b"READY> ", 3.0)
os.kill(pid, 9)
print(json.dumps(shown))
