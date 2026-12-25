"""Say how the console of this Windows shows what is typed into a read that is
open while its echo is turned off or on. The two ways are known by the versions of
Microsoft's console host: up to 1.18, and from 1.19 on."""
import ctypes
import json
import msvcrt
import os
import subprocess
import sys
import threading
import time
from ctypes import wintypes

STEPS = [["the echo is off: ", "later"], ["a hidden read is open: ", {"types": "half"}], ["the echo is back: ", "x"]]


def inside():
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    keys = wintypes.HANDLE(msvcrt.get_osfhandle(0))
    before = wintypes.DWORD()
    assert kernel.GetConsoleMode(keys, ctypes.byref(before))

    def echo(on):
        assert kernel.SetConsoleMode(keys, wintypes.DWORD(before.value if on else before.value & ~0x4))

    def read():
        reader = threading.Thread(target=sys.stdin.readline)
        reader.start()
        # Long enough for the read to be open.
        time.sleep(1)
        return reader

    def say(text):
        sys.stderr.write(text)
        sys.stderr.flush()

    reader = read()
    echo(False)
    say("the echo is off: ")
    reader.join()
    reader = read()
    say("\na hidden read is open: ")
    time.sleep(2)
    echo(True)
    say("\nthe echo is back: ")
    reader.join()


def outside():
    driver = os.path.join(os.path.dirname(os.path.abspath(__file__)), "service_console.py")
    ran = subprocess.run(
        [sys.executable, driver, sys.executable, os.path.abspath(__file__), "inside"],
        env={**os.environ, "OB_SERVICE_TTY_STEPS": json.dumps(STEPS)},
        capture_output=True, text=True, encoding="utf-8",
    )
    print(ran.stderr)
    if ran.returncode:
        sys.exit(f"the run at the console ended with {ran.returncode}")
    begun, later = "later" in ran.stderr, "half" in ran.stderr
    print("Windows", ".".join(map(str, sys.getwindowsversion().platform_version)))
    print(f"a read that began with the echo shows what is typed once it is off: {begun}")
    print(f"a hidden read shows what was typed before, once the echo is back: {later}")
    shape = {(True, False): "up to 1.18", (False, True): "from 1.19 on"}.get((begun, later), "of neither kind")
    print(f"so this console is as those {shape}")


inside() if sys.argv[1:] == ["inside"] else outside()
