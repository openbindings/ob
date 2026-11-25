"""Run a command with a terminal as its standard output: print what it shows."""
import os
import pty
import subprocess
import sys
import termios

master, slave = pty.openpty()
# The command's own bytes, with no carriage return added to a line end.
modes = termios.tcgetattr(slave)
modes[1] &= ~termios.OPOST
termios.tcsetattr(slave, termios.TCSANOW, modes)
child = subprocess.Popen(sys.argv[1:], stdout=slave)
os.close(slave)
while True:
    try:
        part = os.read(master, 8192)
    except OSError:
        break
    if not part:
        break
    sys.stdout.buffer.write(part)
os.close(master)
sys.exit(child.wait())
