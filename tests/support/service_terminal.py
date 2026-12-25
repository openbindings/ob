"""Drive the CLI on a pseudo-terminal and keep a transcript of the prompts."""
import fcntl
import json
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import termios
import time

master, slave = pty.openpty()
if "OB_SERVICE_TTY_COLUMNS" in os.environ:
    size = struct.pack("HHHH", 24, int(os.environ["OB_SERVICE_TTY_COLUMNS"]), 0, 0)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, size)
args = sys.argv[1:] if len(sys.argv) > 2 else [
    sys.argv[1], "--exact", "service_cases::service_driver", "--nocapture", "--quiet"
]


def foreground_signals():
    # The scripted terminal sends these to a foreground command, even when
    # the test runner itself was started in the background or under nohup.
    for sig in (signal.SIGINT, signal.SIGHUP):
        signal.signal(sig, signal.SIG_DFL)


child = subprocess.Popen(
    args,
    stdin=slave, stderr=slave, stdout=subprocess.PIPE, preexec_fn=foreground_signals,
)
# This copy of the terminal stays open until the CLI has exited: on macOS the
# last close of a terminal's child side discards output not yet read here.
transcript = bytearray()
cursor = 0
deadline = time.monotonic() + 10
steps = json.loads(os.environ["OB_SERVICE_TTY_STEPS"])
# A person takes this long to answer each prompt.
pause = float(os.environ.get("OB_SERVICE_TTY_PAUSE", "0"))


def read_some():
    """What the terminal shows within a moment: b"" while the CLI runs and
    shows nothing new, None once it has exited and everything is read. The
    exit is looked at first, so output written just before it is still read."""
    exited = child.poll() is not None
    ready, _, _ = select.select([master], [], [], 0 if exited else 0.05)
    if ready:
        try:
            data = os.read(master, 8192)
        except OSError:
            data = b""
        if data:
            return data
    return None if exited else b""


try:
    for end, answer in steps:
        paste = end == "<paste until EOF>"
        if paste:
            end = "reading the context object from the terminal, not echoed; end with Ctrl-D"
        while transcript.find(end.encode(), cursor) < 0:
            if time.monotonic() >= deadline:
                raise RuntimeError(f"prompt {end!r} did not arrive: {transcript.decode(errors='replace')}")
            data = read_some()
            if data is None:
                # The CLI ended before asking; fail now rather than spin.
                raise RuntimeError(f"terminal closed before {end!r}: {transcript.decode(errors='replace')}")
            transcript.extend(data)
        cursor = transcript.index(end.encode(), cursor) + len(end.encode())
        time.sleep(pause)
        if isinstance(answer, dict):
            # Something else that happens while the question waits.
            if "run" in answer:
                subprocess.run(answer["run"], stdin=subprocess.DEVNULL, capture_output=True, check=True)
            # Keys and no Enter after them.
            if "types" in answer:
                os.write(master, answer["types"].encode())
                continue
            # A key that somebody goes on to press until the CLI has ended.
            if "holds" in answer:
                for _ in range(200):
                    if child.poll() is not None:
                        break
                    os.write(master, answer["holds"].encode())
                    time.sleep(0.001)
                continue
            answer = answer["reply"]
        if paste and termios.tcgetattr(slave)[3] & termios.ECHO:
            raise RuntimeError("terminal echo was not disabled")
        if answer in ("<Ctrl-C>", "<SIGHUP>"):
            child.send_signal(signal.SIGINT if answer == "<Ctrl-C>" else signal.SIGHUP)
        elif answer == "<Ctrl-D>":
            os.write(master, b"\x04")
        else:
            os.write(master, answer.encode() + (b"\n\x04" if paste else b"\n"))
    while True:
        if time.monotonic() >= deadline:
            raise RuntimeError(f"terminal did not close: {transcript.decode(errors='replace')}")
        data = read_some()
        if data is None:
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
    os.close(slave)
    os.close(master)
