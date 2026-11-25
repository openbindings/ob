"""Signal a command at its hidden prompt: say how it ended, and the echo left."""
import os
import pty
import select
import signal
import subprocess
import sys
import termios
import time

name, *command = sys.argv[1:]
master, slave = pty.openpty()


def echo():
    return bool(termios.tcgetattr(slave)[3] & termios.ECHO)


def default():
    # A run in the background starts its commands ignoring Ctrl-C.
    for each in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(each, signal.SIG_DFL)


child = subprocess.Popen(
    command, stdin=slave, stdout=slave, stderr=slave, preexec_fn=default
)
deadline = time.monotonic() + 10
try:
    while echo():
        if child.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError("the prompt did not turn echo off")
        # Read what it prints, so that it never waits for a reader.
        if select.select([master], [], [], 0.01)[0]:
            os.read(master, 8192)
    child.send_signal(getattr(signal, name))
    child.wait(timeout=5)
    print(f"{signal.Signals(-child.returncode).name} echo {'on' if echo() else 'off'}")
finally:
    if child.poll() is None:
        child.kill()
        child.wait()
    os.close(slave)
    os.close(master)
