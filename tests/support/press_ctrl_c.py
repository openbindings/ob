"""Run a program in this console on Windows, and press Ctrl-C there once a file
exists.

  python press_ctrl_c.py FILE PROGRAM WORDS...

Whoever starts this gives it a console of its own, since everything in a console
hears its Ctrl-C.
"""
import ctypes
import os
import signal
import subprocess
import sys
import time

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
signal.signal(signal.SIGINT, signal.SIG_IGN)
# What ignores Ctrl-C hands that on to all that it starts, and this may have been
# started by such a program.
if not kernel.SetConsoleCtrlHandler(None, False):
    raise ctypes.WinError(ctypes.get_last_error())
child = subprocess.Popen(
    sys.argv[2:], stdin=sys.stdin, stdout=sys.stdout, stderr=sys.stderr
)
pressed = False
while child.poll() is None:
    if not pressed and os.path.exists(sys.argv[1]):
        pressed = True
        if not kernel.GenerateConsoleCtrlEvent(0, 0):
            raise ctypes.WinError(ctypes.get_last_error())
    time.sleep(0.01)
sys.exit(child.returncode)
