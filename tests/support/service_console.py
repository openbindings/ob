"""Drive the CLI on a Windows console, as service_terminal.py does on a
pseudo-terminal: the same words, variables and output.

The console is one that this program makes and nobody sees, of just the size the
test asks for (CreatePseudoConsole). A second run of this program is inside it. It
starts the CLI there, types, and reads what the screen shows. So this needs to
understand nothing of what a terminal is sent.
"""
import ctypes
import json
import msvcrt
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from ctypes import wintypes

RESULT = "OB_SERVICE_CONSOLE_RESULT"
# A pseudo-terminal of no given size says that it has none, so nothing wraps there.
# This one has a size, so a row that is full goes on in the next.
WRAPS = "OB_SERVICE_TTY_COLUMNS" in os.environ
COLUMNS = int(os.environ.get("OB_SERVICE_TTY_COLUMNS", "1000"))
# The screen shows the CLI's standard output too.
SHOWS_OUTPUT = "OB_SERVICE_TTY_STDOUT" in os.environ
# The console is closed as soon as this file exists.
CLOSE = os.environ.get("OB_SERVICE_TTY_CLOSE")
# Nothing scrolls away: the screen has more rows than any test fills.
ROWS = 400
# What the screen holds where nothing was written, so that a space at the end of
# a row can be told from an empty place.
EMPTY = "\u2592"
SECONDS = 20

kernel = ctypes.WinDLL("kernel32", use_last_error=True)


class Coord(ctypes.Structure):
    _fields_ = [("x", wintypes.SHORT), ("y", wintypes.SHORT)]


class ScreenInfo(ctypes.Structure):
    _fields_ = [
        ("size", Coord),
        ("cursor", Coord),
        ("attributes", wintypes.WORD),
        ("window", wintypes.SMALL_RECT),
        ("largest", Coord),
    ]


class KeyEvent(ctypes.Structure):
    _fields_ = [
        ("down", wintypes.BOOL),
        ("repeat", wintypes.WORD),
        ("key", wintypes.WORD),
        ("scan", wintypes.WORD),
        ("character", wintypes.WCHAR),
        ("controls", wintypes.DWORD),
    ]


class InputRecord(ctypes.Structure):
    # The key event has the place of a union, which starts at 4 bytes.
    _fields_ = [("type", wintypes.WORD), ("key", KeyEvent)]


class StartupInfo(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("reserved", wintypes.LPWSTR),
        ("desktop", wintypes.LPWSTR),
        ("title", wintypes.LPWSTR),
        ("numbers", wintypes.DWORD * 7),
        ("flags", wintypes.DWORD),
        ("show", wintypes.WORD),
        ("reserved_size", wintypes.WORD),
        ("reserved_bytes", ctypes.c_void_p),
        ("stdin", wintypes.HANDLE),
        ("stdout", wintypes.HANDLE),
        ("stderr", wintypes.HANDLE),
        ("attributes", ctypes.c_void_p),
    ]


class ProcessInfo(ctypes.Structure):
    _fields_ = [
        ("process", wintypes.HANDLE),
        ("thread", wintypes.HANDLE),
        ("process_id", wintypes.DWORD),
        ("thread_id", wintypes.DWORD),
    ]


def call(name, *arguments):
    """Call a function whose result is 0 if it failed. Each argument has its
    ctypes type."""
    if not getattr(kernel, name)(*arguments):
        raise ctypes.WinError(ctypes.get_last_error(), f"{name}: {ctypes.FormatError(ctypes.get_last_error())}")


def pipe():
    read, write = wintypes.HANDLE(), wintypes.HANDLE()
    call("CreatePipe", ctypes.byref(read), ctypes.byref(write), None, wintypes.DWORD(0))
    return read, write


def outside():
    if CLOSE:
        return in_a_console(sys.argv[1:])
    with tempfile.TemporaryDirectory() as folder:
        result = os.path.join(folder, "result.json")
        os.environ[RESULT] = result
        ended = in_a_console([sys.executable, *sys.argv])
        if not os.path.exists(result):
            raise RuntimeError(f"the run inside the console ended with {ended} and left no result")
        with open(result, encoding="utf-8") as file:
            left = json.load(file)
    if "problem" in left:
        raise RuntimeError(left["problem"])
    sys.stdout.buffer.write(left["out"].encode("latin-1"))
    sys.stderr.buffer.write(left["shown"].encode())
    return left["code"]


def in_a_console(command):
    """Run a command in a new console of its own, and wait for its end."""
    keys, keys_end = pipe()
    shown, shown_end = pipe()
    console = ctypes.c_void_p()
    failed = kernel.CreatePseudoConsole(
        Coord(COLUMNS, ROWS), keys, shown_end, wintypes.DWORD(0), ctypes.byref(console)
    )
    if failed:
        raise RuntimeError(f"CreatePseudoConsole: {failed & 0xFFFFFFFF:#x}")
    call("CloseHandle", keys)
    call("CloseHandle", shown_end)

    def discard():
        # The console waits for whoever reads what a terminal would show.
        room, read = ctypes.create_string_buffer(65536), wintypes.DWORD()
        while kernel.ReadFile(shown, room, wintypes.DWORD(len(room)), ctypes.byref(read), None):
            pass

    threading.Thread(target=discard, daemon=True).start()

    size = ctypes.c_size_t()
    kernel.InitializeProcThreadAttributeList(None, wintypes.DWORD(1), wintypes.DWORD(0), ctypes.byref(size))
    attributes = ctypes.create_string_buffer(size.value)
    call("InitializeProcThreadAttributeList", attributes, wintypes.DWORD(1), wintypes.DWORD(0), ctypes.byref(size))
    pseudo_console = ctypes.c_size_t(0x00020016)
    call(
        "UpdateProcThreadAttribute", attributes, wintypes.DWORD(0), pseudo_console,
        console, ctypes.c_size_t(ctypes.sizeof(console)), None, None,
    )
    start = StartupInfo()
    start.cb = ctypes.sizeof(start)
    # With no streams of its own: it would get those of this run, if they are pipes.
    start.flags = 0x100
    start.attributes = ctypes.cast(attributes, ctypes.c_void_p)
    info = ProcessInfo()
    line = ctypes.create_unicode_buffer(subprocess.list2cmdline(command))
    call(
        "CreateProcessW", None, line, None, None, wintypes.BOOL(False),
        wintypes.DWORD(0x00080000), None, None, ctypes.byref(start), ctypes.byref(info),
    )
    kernel.ClosePseudoConsole.restype = None
    last = time.monotonic() + SECONDS + 10
    while kernel.WaitForSingleObject(info.process, wintypes.DWORD(10)) and time.monotonic() < last:
        if CLOSE and os.path.exists(CLOSE):
            kernel.ClosePseudoConsole(console)
            console = None
            kernel.WaitForSingleObject(info.process, wintypes.DWORD(SECONDS * 1000))
            break
    ended = wintypes.DWORD()
    call("GetExitCodeProcess", info.process, ctypes.byref(ended))
    # This ends whatever is still in the console.
    if console:
        kernel.ClosePseudoConsole(console)
    return ended.value


class Console:
    """The console that this run is inside."""

    def __init__(self):
        self.keys = os.open("CONIN$", os.O_RDWR | os.O_BINARY)
        self.screen = os.open("CONOUT$", os.O_RDWR | os.O_BINARY)
        info = self.info()
        window = info.window.Right - info.window.Left + 1
        if (window, info.size.x) != (COLUMNS, COLUMNS) or info.size.y < ROWS:
            raise RuntimeError(
                f"the console has {window} columns in view, {info.size.x} in all and {info.size.y} rows, "
                f"and not {COLUMNS} and {ROWS}"
            )
        done = wintypes.DWORD()
        call(
            "FillConsoleOutputCharacterW", self.handle(self.screen), wintypes.WCHAR(EMPTY),
            wintypes.DWORD(info.size.x * info.size.y), Coord(0, 0), ctypes.byref(done),
        )
        self.first = info.cursor.y

    @staticmethod
    def handle(file):
        return wintypes.HANDLE(msvcrt.get_osfhandle(file))

    def info(self):
        info = ScreenInfo()
        call("GetConsoleScreenBufferInfo", self.handle(self.screen), ctypes.byref(info))
        return info

    def mode(self):
        mode = wintypes.DWORD()
        call("GetConsoleMode", self.handle(self.keys), ctypes.byref(mode))
        return mode.value

    def echoes(self):
        return bool(self.mode() & 0x4)

    def text(self):
        """All that was written, up to the cursor."""
        last = self.info().cursor.y
        if last >= ROWS - 1:
            raise RuntimeError(f"the screen of {ROWS} rows is full")
        shown = ""
        for row in range(self.first, last + 1):
            room, read = ctypes.create_unicode_buffer(COLUMNS + 1), wintypes.DWORD()
            call(
                "ReadConsoleOutputCharacterW", self.handle(self.screen), room,
                wintypes.DWORD(COLUMNS), Coord(0, row), ctypes.byref(read),
            )
            row = room[: read.value].rstrip(EMPTY + "\0")
            # A tab leaves places empty. A person sees no difference to a space.
            shown += row.replace(EMPTY, " ")
            if WRAPS or len(row) < COLUMNS:
                shown += "\n"
        return shown.removesuffix("\n")

    def types(self, text):
        records = (InputRecord * (2 * len(text)))()
        for n, character in enumerate(text):
            key, controls = 0, 0
            if character == "\r":
                key = 0x0D
            elif character < " ":
                # A letter with Ctrl.
                key, controls = ord(character) + 64, 0x8
            for up in (0, 1):
                records[2 * n + up] = InputRecord(1, KeyEvent(not up, 1, key, 0, character, controls))
        done = wintypes.DWORD()
        call(
            "WriteConsoleInputW", self.handle(self.keys), records,
            wintypes.DWORD(len(records)), ctypes.byref(done),
        )
        if done.value != len(records):
            raise RuntimeError(f"{done.value} of {len(records)} keys were typed")


def inside():
    args = sys.argv[1:] if len(sys.argv) > 2 else [
        sys.argv[1], "--exact", "service_cases::service_driver", "--nocapture", "--quiet"
    ]
    # This run hears each Ctrl-C too. What it ignores in the other way, a program
    # that it starts would ignore as well.
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    call("SetConsoleCtrlHandler", None, wintypes.BOOL(False))
    console = Console()
    before = console.mode()
    stdout = console.screen if SHOWS_OUTPUT else subprocess.PIPE
    child = subprocess.Popen(args, stdin=console.keys, stderr=console.screen, stdout=stdout)
    out = []
    reader = threading.Thread(target=lambda: out.append(child.stdout.read() if child.stdout else b""))
    reader.start()
    try:
        play(console, child)
        child.wait(SECONDS)
        reader.join(5)
        # Read again now: what it wrote just before its end is there too.
        shown = console.text()
        if console.mode() != before:
            raise RuntimeError(f"the console was left in mode {console.mode():#x}, and it was {before:#x}: {shown}")
        return {"code": child.returncode, "out": out[0].decode("latin-1"), "shown": shown}
    except subprocess.TimeoutExpired:
        raise RuntimeError(f"it did not end: {console.text()}") from None
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()


def play(console, child):
    pause = float(os.environ.get("OB_SERVICE_TTY_PAUSE", "0"))
    deadline = time.monotonic() + SECONDS
    cursor = 0
    for end, answer in json.loads(os.environ["OB_SERVICE_TTY_STEPS"]):
        end = end.replace("\r\n", "\n")
        paste = end == "<paste until EOF>"
        if paste:
            end = "reading the context object from the terminal, not echoed; end with Ctrl-Z"
        while True:
            ended = child.poll() is not None
            shown = console.text()
            at = shown.find(end, cursor)
            if at >= 0:
                break
            if ended:
                raise RuntimeError(f"it ended before {end!r}: {shown}")
            if time.monotonic() >= deadline:
                raise RuntimeError(f"prompt {end!r} did not arrive: {shown}")
            time.sleep(0.01)
        cursor = at + len(end)
        time.sleep(pause)
        if isinstance(answer, dict):
            # Something else that happens while the question waits.
            if "run" in answer:
                subprocess.run(answer["run"], stdin=subprocess.DEVNULL, capture_output=True, check=True)
            # Keys and no Enter after them.
            if "types" in answer:
                console.types(answer["types"].replace("\n", "\r"))
                continue
            # A key that somebody goes on to press until the CLI has ended.
            if "holds" in answer:
                for _ in range(200):
                    if child.poll() is not None:
                        break
                    console.types(answer["holds"])
                    time.sleep(0.001)
                continue
            answer = answer["reply"]
        # Whatever says that it is not echoed has to be.
        if "not echoed" in end and console.echoes():
            raise RuntimeError(f"the console echoes what is typed after {end!r}")
        if answer == "<Ctrl-C>":
            call("GenerateConsoleCtrlEvent", wintypes.DWORD(0), wintypes.DWORD(0))
        elif answer == "<Ctrl-D>":
            # The end of the input is another key here.
            console.types("\x1a")
        elif answer == "<SIGHUP>":
            raise RuntimeError("Windows has no SIGHUP")
        else:
            console.types(answer.replace("\n", "\r") + "\r" + ("\x1a" if paste else ""))


if RESULT in os.environ:
    place = os.environ.pop(RESULT)
    try:
        left = inside()
    except BaseException:
        left = {"problem": traceback.format_exc()}
    with open(place + ".new", "w", encoding="utf-8") as file:
        json.dump(left, file)
    os.replace(place + ".new", place)
else:
    sys.exit(outside())
