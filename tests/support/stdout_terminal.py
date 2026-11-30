"""Run a command with a terminal as its standard output: print what it shows."""
import os
import pty
import select
import subprocess
import sys
import termios

master, slave = pty.openpty()
# The command's own bytes, with no carriage return added to a line end.
modes = termios.tcgetattr(slave)
modes[1] &= ~termios.OPOST
termios.tcsetattr(slave, termios.TCSANOW, modes)
child = subprocess.Popen(sys.argv[1:], stdout=slave)
# This copy of the terminal stays open until the command has exited: on macOS
# the last close of a terminal's child side discards output not yet read here.
while True:
    # The exit is looked at first, so output written just before it is still read.
    exited = child.poll() is not None
    if not select.select([master], [], [], 0 if exited else 0.05)[0]:
        if exited:
            break
        continue
    try:
        part = os.read(master, 8192)
    except OSError:
        break
    if not part:
        break
    sys.stdout.buffer.write(part)
os.close(slave)
os.close(master)
sys.exit(child.wait())
