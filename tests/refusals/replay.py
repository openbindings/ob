"""Replay isolated release CLI fixtures. Run on POSIX for PTYs, FIFOs and signals."""
import contextlib
from copy import deepcopy
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
FILES = json.loads((HERE / "files.json").read_text())
CASES = {}
for recipe in map(json.loads, (HERE / "cases.jsonl").read_text().splitlines()):
    if recipe["name"] in CASES:
        raise ValueError(f"duplicate CLI case {recipe['name']}")
    CASES[recipe["name"]] = recipe


def value(key):
    recipe = FILES[key]
    if "contracts" in recipe:
        root = HERE.parents[1]
        documents = [json.loads((root / path).read_text()) for path in recipe["contracts"]]
        data = documents[0]
        for contract in documents[1:]:
            for group in ["operations", "schemas"]:
                data[group].update(contract[group])
    elif "base" in recipe:
        data = value(recipe["base"])
        for path, *replacement in recipe["patch"]:
            parent = data
            for part in path[:-1]:
                parent = parent[part]
            if replacement:
                parent[path[-1]] = deepcopy(replacement[0])
            else:
                del parent[path[-1]]
    else:
        data = deepcopy(recipe["value"])
    if "nest" in recipe:
        data = data.replace("@opens@", "[" * recipe["nest"]).replace("@closes@", "]" * recipe["nest"])
    if "bad_operations" in recipe:
        data["operations"] = {"op" + str(i): {"bad": 1} for i in range(recipe["bad_operations"])}
    return data


def write(path, content):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.write_text(content if isinstance(content, str) else json.dumps(content, ensure_ascii=False))
    path.chmod(0o600)


@contextlib.contextmanager
def servers():
    with contextlib.ExitStack() as stack:
        for port in [19940, 19941, 19942, 19943, 19944, 19985, 19986, 19987]:
            process = subprocess.Popen([sys.executable, HERE / "servers.py", str(port)], stdout=subprocess.PIPE)
            def stop(child, address):
                child.terminate()
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
                child.stdout.close()
                print(f"stopped listener {address}, PID {child.pid}", file=sys.stderr)
            stack.callback(stop, process, port)
            print(f"started listener {port}, PID {process.pid}", file=sys.stderr)
            if not select.select([process.stdout], [], [], 8)[0] or process.stdout.readline() != b"ready\n":
                raise RuntimeError(f"listener {port} failed to start")
        yield


def terminal(argv, work, env, replies):
    source, target = pty.openpty()
    attach = ("import fcntl,os,sys,termios; os.setsid(); "
              "fcntl.ioctl(0,termios.TIOCSCTTY,0); os.execv(sys.argv[1],sys.argv[1:])")
    with tempfile.TemporaryFile() as stdout:
        process = subprocess.Popen([sys.executable, "-c", attach, *argv], cwd=work, env=env,
                                   stdin=target, stdout=stdout, stderr=target)
        os.close(target)
        output = bytearray()
        responses = iter(replies)
        reply = next(responses, None)
        cursor = 0
        try:
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if not select.select([source], [], [], .1)[0]:
                    if process.poll() is not None:
                        break
                    continue
                try:
                    chunk = os.read(source, 65536)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
                    break
                if not chunk:
                    break
                output.extend(chunk)
                while reply:
                    marker, response = reply
                    start = output.find(marker.encode(), cursor)
                    if start < 0:
                        break
                    cursor = start + len(marker.encode())
                    if isinstance(response, dict) and "signal" in response:
                        process.send_signal(getattr(signal, "SIG" + response["signal"]))
                    else:
                        if isinstance(response, dict) and "write" in response:
                            for file, data in response["write"].items():
                                write(work / file, data)
                            response = response["reply"]
                        data = response.encode() if isinstance(response, str) else bytes.fromhex(response["hex"])
                        os.write(source, data)
                    reply = next(responses, None)
            process.wait(timeout=1)
        finally:
            os.close(source)
            if process.poll() is None:
                process.kill()
                process.wait()
        stdout.seek(0)
        return subprocess.CompletedProcess(argv, process.returncode, stdout.read(), bytes(output))


def execute(binary, case, mode, work, stack):
    config = work / "config"
    config.mkdir(mode=0o700)
    env = {k: v for k, v in os.environ.items() if not k.startswith("OB_") and "proxy" not in k.lower()}
    env.update(OB_CONFIG_DIR=str(config), HOME=str(work), TERM="dumb", NO_COLOR="1")
    for name, key in case["files"].items():
        data = value(key)
        if name == "a.obi" and (case.get("wide") or case.get("wide_proposal")):
            schema = {"allOf": [True] * 140001}
            if case.get("wide_proposal"):
                data["schemas"]["Wide"] = schema
            else:
                data = {"openbindings":"0.2.0","operations":{"op":{"output":{"$ref":"#/schemas/S"}}},"schemas":{"S":schema}}
                if case.get("wide_source"):
                    data["sources"] = {"api":{"kind":"local.openapi-3.1.r3","data":{"document":{"openapi":"3.1.0","info":{"title":"A","version":"1"},"paths":{"/x":{"get":{"operationId":"go","responses":{"200":{"description":"ok"}}}}}}}}}
        if case.get("heavy_example"):
            # One value's part of the work is small beside so many others.
            examples = {f"e{i}": {"output": []} for i in range(50000)}
            examples["heavy"] = {"input": [{"id": i} for i in range(10000)]}
            data["operations"]["read"]["examples"] = examples
        if case.get("large_reference_inventory"):
            data["operations"]["read"]["input"] = {"$defs": {"x" * 8192: {"allOf": [{"$ref": "#/schemas/T"}] * 1100}}}
            data["schemas"] = {"T": {}}
        if "record" in FILES[key]:
            data = FILES[key]["record"] + "\n" + json.dumps(data)
        write(work / name, data)
    for name in case.get("dirs", []):
        (work / name).mkdir()
    for name in case.get("symlinks", []):
        (work / name).symlink_to("missing.obi")
    for name in case.get("fifos", []):
        os.mkfifo(work / name)
    if case.get("bad_config"):
        write(work / "file", "file")
        env["OB_CONFIG_DIR"] = str(work / "file")
    def run(args, **kwargs):
        return subprocess.run([binary, *args], cwd=work, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, timeout=case.get("timeout", 45), **kwargs)
    for argv in case.get("setup", []):
        prior = run(argv, input=b"")
        if prior.returncode:
            raise AssertionError(f"setup {argv} failed: {prior.stderr!r}")
    for action in case.get("records", []) + (["corrupt"] if case.get("corrupt_record") else []):
        for path in (config / "contexts").iterdir():
            if len(path.name) == 64:
                if action == "corrupt":
                    write(path, "{invalid")
                elif action == "newer":
                    write(path, {**json.loads(path.read_text()), "version": 2})
                elif action == "directory":
                    path.unlink()
                    path.mkdir()
    for name, modebits in {**case.get("permissions", {}), **case.get("mode", {})}.items():
        path = work / name
        stack.callback(path.chmod, path.stat().st_mode)
        path.chmod(int(modebits, 8) if isinstance(modebits, str) else modebits)
    for old, new in case.get("copy", []):
        shutil.copyfile(work / old, work / new)
    for old, new in case.get("move", []):
        (work / old).rename(work / new)
    if case.get("config_lock"):
        path = config / "contexts/.lock"
        path.parent.mkdir(mode=0o700, exist_ok=True)
        lock = stack.enter_context(path.open("ab"))
        path.chmod(0o600)
        fcntl.flock(lock, fcntl.LOCK_EX)
    env.update(case.get("env", {}))
    args = [*case["args"], *{"text": [], "json": ["-F", "json"], "frames": ["-F","json","--frames"]}[mode]]
    argv = [binary, *args]
    if "terminal" in case:
        result = terminal(argv, work, env, case["terminal"])
    elif case.get("stdin_error") or case.get("stdin_dir"):
        fd = os.open(work, os.O_RDONLY)
        stack.callback(os.close, fd)
        result = run(args, stdin=fd)
    elif case.get("signal"):
        with subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=work, env=env) as p:
            time.sleep(.35)
            p.send_signal(getattr(signal, case["signal"]))
            out, err = p.communicate(timeout=5)
            result = subprocess.CompletedProcess(argv, p.returncode, out, err)
    elif case.get("close_output"):
        reader, writer = os.pipe()
        os.close(reader)
        stack.callback(os.close, writer)
        result = subprocess.run(argv, input=b"", stdout=writer, stderr=subprocess.PIPE, cwd=work, env=env, timeout=10)
        result.stdout = b""
    elif case.get("output_full"):
        with (work / "full").open("wb") as stdout:
            stdout.seek(4 << 20)
            result = subprocess.run(
                ["/bin/sh", "-c", 'trap "" XFSZ; ulimit -f 4096; exec "$@"', "sh", *argv],
                cwd=work, env=env, input=b"", stdout=stdout, stderr=subprocess.PIPE, timeout=10,
            )
        result.stdout = b""
    else:
        result = run(args, input=case.get("stdin", "").encode())
    observed = [run(args, input=b"") for args in case.get("after", [])]
    if prefix := case.get("follow_hint"):
        hint = next((line.removeprefix(prefix) for line in result.stderr.decode().splitlines()
                     if line.startswith(prefix)), "")
        words = shlex.split(hint)
        if words and words[0] == "ob":
            followed = run(words[1:], input=case.get("stdin", "").encode())
            followed.stdout = f"exit {followed.returncode}\n".encode() + followed.stdout
            observed.append(followed)
    def clean(data):
        return data.decode(errors="replace").replace("\r\n", "\n").replace(str(work.resolve()), "<work>").replace(str(work), "<work>")
    return {"exit": result.returncode, "stdout": clean(result.stdout), "stderr": clean(result.stderr),
            "after": [clean(r.stdout + r.stderr) for r in observed]}


def replay(binary, name, mode):
    with tempfile.TemporaryDirectory(prefix="ob-refusal-") as path, contextlib.ExitStack() as stack:
        return execute(binary, CASES[name], mode, Path(path), stack)
