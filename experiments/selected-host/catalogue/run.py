"""Library catalogue driver.

Usage: python3 -I run.py ABSOLUTE_HOST

Runs the existing host binary against local OBIs, trusted configs written to a
temporary directory (removed afterwards) and synthetic stdlib providers. Every
host run is bounded by WAIT seconds. Exits 0 only if every check passes.
"""
import json
import os
import selectors
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
OBI_V1 = os.path.join(HERE, "obi", "catalogue-v1.obi.json")
OBI_V2 = os.path.join(HERE, "obi", "catalogue-v2.obi.json")
MAIN = os.path.join(HERE, "providers", "catalogue_provider.py")
UNION = os.path.join(HERE, "providers", "union_catalogue.py")
HOLDINGS = os.path.join(HERE, "fixtures", "holdings.jsonl")
DAMAGED = os.path.join(HERE, "fixtures", "holdings-damaged.jsonl")
UNION_DATA = os.path.join(HERE, "fixtures", "union.json")
PY = sys.executable
WAIT = 15
# Synthetic, not a credential. Providers refuse to run if they can see it.
HOST_ENV = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "CATALOGUE_TOKEN": "synthetic-token-not-a-secret"}

HOST = TMP = None
_seq = 0


class Failure(Exception):
    pass


def check(cond, msg):
    if not cond:
        raise Failure(msg)


def dumps(value):
    return json.dumps(value, separators=(",", ":"), sort_keys=True)


def line(value):
    return (dumps(value) + "\n").encode()


def hit(n, rid, title, author, year, branch="Main"):
    return {"type": "hit", "request": n, "id": rid, "title": title, "author": author, "year": year, "branch": branch}


def end(n, count):
    return {"type": "end", "request": n, "count": count}


DICKENS_MAIN = [hit(1, "MAIN-001", "Bleak House", "Charles Dickens", 1853),
                hit(1, "MAIN-002", "Great Expectations", "Charles Dickens", 1861),
                hit(1, "MAIN-003", "A Tale of Two Cities", "Charles Dickens", 1859)]
DICKENS_UNION = [hit(1, "U-CEN-10", "Oliver Twist", "Charles Dickens", 1838, "Central"),
                 hit(1, "U-CEN-11", "David Copperfield", "Charles Dickens", 1850, "Central"),
                 hit(1, "U-EAS-20", "Bleak House", "Charles Dickens", 1853, "Eastside")]
WHALING = line({"query": "whaling"})
WHALING_OUT = line(hit(1, "MAIN-004", "Moby-Dick", "Herman Melville", 1851)) + line(end(1, 1))


# --- Minimal evaluator for exactly the keywords these OBIs use ---------------

KNOWN = {"$ref", "anyOf", "type", "const", "enum", "minLength", "minimum", "maximum",
         "properties", "required", "additionalProperties", "items", "description"}
TYPES = {"object": lambda v: isinstance(v, dict), "array": lambda v: isinstance(v, list),
         "string": lambda v: isinstance(v, str), "integer": lambda v: type(v) is int,
         "boolean": lambda v: isinstance(v, bool)}


def valid(v, s, root):
    if isinstance(s, bool):
        return s
    unknown = set(s) - KNOWN
    if unknown:
        raise Failure(f"driver evaluator does not support {sorted(unknown)}")
    if "$ref" in s and not valid(v, root["schemas"][s["$ref"].removeprefix("#/schemas/")], root):
        return False
    if "anyOf" in s and not any(valid(v, sub, root) for sub in s["anyOf"]):
        return False
    if "type" in s and not TYPES[s["type"]](v):
        return False
    if "const" in s and not (type(v) is type(s["const"]) and v == s["const"]):
        return False
    if "enum" in s and v not in s["enum"]:
        return False
    if isinstance(v, str) and len(v) < s.get("minLength", 0):
        return False
    if type(v) is int and not s.get("minimum", v) <= v <= s.get("maximum", v):
        return False
    if isinstance(v, dict):
        props = s.get("properties", {})
        if any(k not in v for k in s.get("required", [])):
            return False
        if s.get("additionalProperties") is False and set(v) - set(props):
            return False
        if any(k in v and not valid(v[k], sub, root) for k, sub in props.items()):
            return False
    if isinstance(v, list) and "items" in s and not all(valid(x, s["items"], root) for x in v):
        return False
    return True


def conforms(obi_path, operation, values):
    with open(obi_path, encoding="utf-8") as f:
        root = json.load(f)
    schema = root["operations"][operation]["output"]
    for v in values:
        check(valid(v, schema, root), f"{operation} output violates OBI schema: {v}")


def parse(out):
    check(out.endswith(b"\n") or not out, f"output not newline-terminated: {out[-80:]!r}")
    return [json.loads(raw) for raw in out.splitlines()]


# --- Trusted config construction ---------------------------------------------

def entry(name, operation, provider, *args, **extra):
    return {"name": name, "operation": operation, "program": PY,
            "args": ["-I", provider, *args], "mode": "pipe", **extra}


def search_main(name="search", holdings=HOLDINGS, operation="catalogue.search", **extra):
    return entry(name, operation, MAIN, "search", "--holdings", holdings, **extra)


def avail_main(name="availability", operation="catalogue.availability", **extra):
    return entry(name, operation, MAIN, "availability", "--holdings", HOLDINGS, **extra)


def search_union(name="search", **extra):
    return entry(name, "catalogue.search", UNION, "search", "--union", UNION_DATA, **extra)


def write(content):
    global _seq
    _seq += 1
    path = os.path.join(TMP, f"file{_seq}.json")
    with open(path, "w", encoding="utf-8") as f:
        f.write(content if isinstance(content, str) else json.dumps(content))
    return path


def cfg_path(cfg):
    return cfg if isinstance(cfg, str) else write(cfg)


# --- Host runners ------------------------------------------------------------

def run(obi, cfg, exposure, data=b""):
    p = subprocess.Popen([HOST, obi, cfg_path(cfg), exposure], stdin=subprocess.PIPE,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=HOST_ENV, cwd=TMP)
    try:
        out, err = p.communicate(data, timeout=WAIT)
    except subprocess.TimeoutExpired:
        p.kill()
        p.communicate()
        raise Failure(f"host did not finish within {WAIT}s")
    return p.returncode, out, err


class Session:
    """Host process kept open so responses can be read before input closes."""

    def __init__(self, obi, cfg, exposure):
        self.err = tempfile.TemporaryFile(dir=TMP)
        self.p = subprocess.Popen([HOST, obi, cfg_path(cfg), exposure], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=self.err, env=HOST_ENV, cwd=TMP)
        self.sel = selectors.DefaultSelector()
        self.sel.register(self.p.stdout, selectors.EVENT_READ)
        self.buf = b""

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        if self.p.poll() is None:
            self.p.kill()
        self.p.wait()
        for stream in (self.p.stdin, self.p.stdout):
            try:
                stream.close()
            except OSError:
                pass
        self.sel.close()
        self.err.close()

    def send(self, data):
        self.p.stdin.write(data)
        self.p.stdin.flush()

    def values_until(self, done):
        values, deadline = [], time.monotonic() + WAIT
        while True:
            while b"\n" in self.buf:
                raw, self.buf = self.buf.split(b"\n", 1)
                values.append(json.loads(raw))
                if done(values[-1]):
                    return values
            left = deadline - time.monotonic()
            check(left > 0 and self.sel.select(left), f"no complete response within {WAIT}s: {values}")
            chunk = os.read(self.p.stdout.fileno(), 65536)
            check(chunk, f"host output ended before response completed: {values}")
            self.buf += chunk

    def finish(self):
        """Close input (communicate does so) and collect the rest."""
        try:
            rest, _ = self.p.communicate(timeout=WAIT)
        except subprocess.TimeoutExpired:
            raise Failure(f"host did not exit within {WAIT}s of input closing")
        self.err.seek(0)
        return self.p.returncode, self.buf + rest, self.err.read()


def terminal(v):
    return v["type"] in ("end", "problem", "availability")


# --- Tests -------------------------------------------------------------------

TESTS = []


def test(fn):
    TESTS.append(fn)
    return fn


@test
def many_then_zero_results_incrementally():
    with Session(OBI_V1, {"entries": [search_main()]}, "search") as s:
        s.send(line({"query": "Dickens"}))
        first = s.values_until(terminal)  # answered while input is still open
        check(first == DICKENS_MAIN + [end(1, 3)], f"dickens: {first}")
        s.send(line({"query": "tolkien"}))
        second = s.values_until(terminal)
        check(second == [end(2, 0)], f"tolkien: {second}")
        rc, rest, err = s.finish()
    check(rc == 0 and rest == b"", f"close: rc={rc} rest={rest!r} err={err!r}")
    conforms(OBI_V1, "catalogue.search", first + second)


@test
def alias_identifies_operation_and_output_is_exact():
    rc, out, err = run(OBI_V1, {"entries": [search_main(operation="lib.catalogue.search")]}, "search", WHALING)
    check(rc == 0 and out == WHALING_OUT, f"rc={rc} out={out!r} err={err!r}")


@test
def limit_and_problem_values():
    data = line({"query": "charles", "limit": 2}) + b"not json\n" + line({"query": "emma", "shelf": "A"})
    rc, out, err = run(OBI_V1, {"entries": [search_main()]}, "search", data)
    values = parse(out)
    check(rc == 0, f"rc={rc} err={err!r}")
    check(values[:3] == DICKENS_MAIN[:2] + [end(1, 2)], f"limited: {values[:3]}")
    check([v["type"] for v in values[3:]] == ["problem", "problem"], f"problems: {values[3:]}")
    conforms(OBI_V1, "catalogue.search", values)


@test
def rebind_search_to_union_supplier_with_obi_unchanged():
    with open(OBI_V1, "rb") as f:
        before = f.read()
    data = line({"query": "dickens"}) + WHALING
    rc, out, err = run(OBI_V1, {"entries": [search_union()]}, "search", data)
    values = parse(out)
    check(rc == 0, f"rc={rc} err={err!r}")
    check(values == DICKENS_UNION + [end(1, 3), end(2, 0)], f"union: {values}")
    conforms(OBI_V1, "catalogue.search", values)
    with open(OBI_V1, "rb") as f:
        check(f.read() == before, "application OBI changed")


@test
def new_operation_via_revised_obi_and_config():
    cfg = write({"entries": [search_main(), avail_main()]})
    data = line({"id": "MAIN-004"}) + line({"id": "MAIN-999"})
    rc, out, err = run(OBI_V2, cfg, "availability", data)
    values = parse(out)
    check(rc == 0, f"rc={rc} err={err!r}")
    check(values[0] == {"type": "availability", "request": 1, "id": "MAIN-004",
                        "copies": [{"branch": "Main", "status": "on-shelf"},
                                   {"branch": "Main", "status": "in-transit"}]}, f"availability: {values}")
    check(values[1]["type"] == "problem" and len(values) == 2, f"unknown id: {values}")
    conforms(OBI_V2, "catalogue.availability", values)
    rc, out, err = run(OBI_V2, cfg, "search", WHALING)
    check(rc == 0 and out == WHALING_OUT, f"search under v2: rc={rc} out={out!r}")
    rc, out, err = run(OBI_V1, cfg, "search", WHALING)  # v1 cannot support the new entry
    expect_refused(rc, out, err, "v1 OBI with availability entry")


@test
def exposure_is_opt_in():
    cfg = write({"entries": [search_main()]})
    expect_refused(*run(OBI_V2, cfg, "availability", line({"id": "MAIN-004"})), "unexposed availability")
    expect_refused(*run(OBI_V2, cfg, "catalogue.availability", line({"id": "MAIN-004"})), "operation key as exposure")
    rc, out, _ = run(OBI_V2, cfg, "search", WHALING)
    check(rc == 0 and out == WHALING_OUT, "exposed search still works")
    expect_refused(*run(OBI_V1, {"entries": []}, "search", WHALING), "empty entries")


@test
def late_failure_preserves_prefix_and_status():
    rc, out, err = run(OBI_V1, {"entries": [search_main(holdings=DAMAGED)]}, "search", line({"query": "dickens"}))
    check(out == line(DICKENS_MAIN[0]) + line(DICKENS_MAIN[1]), f"prefix: {out!r}")
    check(rc == 4, f"expected provider status 4, got {rc}; err={err!r}")
    check(b"unreadable holdings record" in err, f"stderr: {err!r}")


@test
def credentials_in_host_env_do_not_reach_provider():
    p = subprocess.run([PY, "-I", MAIN, "search", "--holdings", HOLDINGS], input=WHALING,
                       capture_output=True, env=HOST_ENV, timeout=WAIT)
    check(p.returncode == 5, f"probe should refuse with the token visible: {p.returncode}")
    rc, out, err = run(OBI_V1, {"entries": [search_main()]}, "search", WHALING)
    check(rc == 0 and out == WHALING_OUT, f"rc={rc} err={err!r}")


@test
def output_and_input_limits_are_exact():
    n_out, n_in = len(WHALING_OUT), len(WHALING)
    rc, out, _ = run(OBI_V1, {"entries": [search_main(maxOutputBytes=n_out)]}, "search", WHALING)
    check(rc == 0 and out == WHALING_OUT, f"output at limit: rc={rc}")
    rc, out, _ = run(OBI_V1, {"entries": [search_main(maxOutputBytes=n_out - 1)]}, "search", WHALING)
    check(rc != 0 and len(out) <= n_out - 1, f"output over limit: rc={rc} len={len(out)}")
    rc, out, _ = run(OBI_V1, {"entries": [search_main(maxInputBytes=n_in)]}, "search", WHALING)
    check(rc == 0 and out == WHALING_OUT, f"input at limit: rc={rc}")
    rc, out, _ = run(OBI_V1, {"entries": [search_main(maxInputBytes=n_in - 1)]}, "search", WHALING)
    check(rc != 0, f"input over limit: rc={rc}")
    ceilings = search_main(maxInputBytes=75497473, maxOutputBytes=8388608, timeoutMs=30000)
    rc, out, _ = run(OBI_V1, {"entries": [ceilings]}, "search", WHALING)
    check(rc == 0 and out == WHALING_OUT, f"ceilings accepted: rc={rc}")


@test
def timeout_ends_idle_session():
    with Session(OBI_V1, {"entries": [search_main(timeoutMs=400)]}, "search") as s:
        started = time.monotonic()
        try:
            rc = s.p.wait(timeout=WAIT)  # input deliberately left open
        except subprocess.TimeoutExpired:
            raise Failure("host ignored timeoutMs")
        check(rc != 0, f"timeout should fail, rc={rc}")
        check(time.monotonic() - started >= 0.3, "host exited before the timeout could elapse")


def expect_refused(rc, out, err, label):
    check(rc != 0, f"{label}: expected refusal, rc=0 out={out!r}")
    check(out == b"", f"{label}: provider output leaked: {out!r}")
    check(err.strip(), f"{label}: no diagnostic on stderr")


def bad(**changes):
    e = search_main(name="bad")
    for k, v in changes.items():
        if v is None:
            e.pop(k)
        else:
            e[k] = v
    return e


def obi_variant(mutate):
    with open(OBI_V1, encoding="utf-8") as f:
        doc = json.load(f)
    mutate(doc)
    return write(doc)


# Each bad config keeps a valid "search" entry, so refusal shows whole-config validation.
REJECTED_CONFIGS = {
    "unsupported operation (v2-only)": [avail_main()],
    "unknown operation": [bad(operation="catalogue.reserve")],
    "duplicate exposure name": [search_main(name="search", holdings=DAMAGED)],
    "duplicate canonical operation via alias": [bad(operation="lib.catalogue.search")],
    "relative program": [bad(program="python3")],
    "program is the host": ["HOST"],
    "program is a symlink to the host": ["HOSTLINK"],
    "missing absolute program": [bad(program="/nonexistent/catalogue13/provider")],
    "unknown mode": [bad(mode="shell")],
    "missing mode": [bad(mode=None)],
    "missing program": [bad(program=None)],
    "missing name": [bad(name=None)],
    "missing operation": [bad(operation=None)],
    "args not a string list": [bad(args="-I provider.py")],
    "unknown entry field": [bad(env={"CATALOGUE_TOKEN": "x"})],
    "zero maxOutputBytes": [bad(maxOutputBytes=0)],
    "negative timeoutMs": [bad(timeoutMs=-1)],
    "fractional maxInputBytes": [bad(maxInputBytes=1.5)],
    "string timeoutMs": [bad(timeoutMs="1000")],
    "boolean maxOutputBytes": [bad(maxOutputBytes=True)],
    "maxInputBytes over ceiling": [bad(maxInputBytes=75497474)],
    "maxOutputBytes over ceiling": [bad(maxOutputBytes=8388609)],
    "timeoutMs over ceiling": [bad(timeoutMs=30001)],
}


@test
def invalid_configs_refused_before_dispatch():
    link = os.path.join(TMP, "host-link")
    os.symlink(HOST, link)
    failures = []
    for label, extra in REJECTED_CONFIGS.items():
        extra = [bad(program={"HOST": HOST, "HOSTLINK": link}[e]) if isinstance(e, str) else e for e in extra]
        try:
            expect_refused(*run(OBI_V1, {"entries": [search_main()] + extra}, "search", WHALING), label)
        except Failure as exc:
            failures.append(str(exc))
    whole = {
        "unknown top-level field": {"entries": [search_main()], "fallback": "search"},
        "entries not a list": {"entries": {"search": search_main()}},
        "config not JSON": "{entries: [",
    }
    for label, cfg in whole.items():
        try:
            expect_refused(*run(OBI_V1, write(cfg), "search", WHALING), label)
        except Failure as exc:
            failures.append(str(exc))
    check(not failures, "; ".join(failures))


@test
def unknown_exposure_refused():
    expect_refused(*run(OBI_V1, {"entries": [search_main()]}, "browse", WHALING), "unknown exposure")


@test
def nonconformant_obi_refused_before_dispatch():
    cases = {
        "binding to missing operation": lambda d: d["bindings"].update(
            {"x": {"operation": "catalogue.reserve", "source": "catalogueProcess"}}),
        "ambiguous alias across operations": lambda d: d["operations"].update(
            {"catalogue.browse": {"aliases": ["lib.catalogue.search"]}}),
        "openbindings not SemVer": lambda d: d.update(openbindings="0.2"),
        "unknown operation field": lambda d: d["operations"]["catalogue.search"].update(program="/bin/sh"),
    }
    failures = []
    for label, mutate in cases.items():
        try:
            expect_refused(*run(obi_variant(mutate), {"entries": [search_main()]}, "search", WHALING), label)
        except Failure as exc:
            failures.append(str(exc))
    check(not failures, "; ".join(failures))


def main(argv):
    global HOST, TMP
    if len(argv) != 1 or not os.path.isabs(argv[0]):
        print("usage: python3 -I run.py ABSOLUTE_HOST", file=sys.stderr)
        return 2
    HOST = argv[0]
    failed = 0
    with tempfile.TemporaryDirectory(prefix="catalogue13-") as tmp:
        TMP = tmp
        for fn in TESTS:
            try:
                fn()
                print(f"PASS {fn.__name__}")
            except Exception as exc:  # report malformed host output as a failure, not a crash
                failed += 1
                print(f"FAIL {fn.__name__}: {type(exc).__name__}: {exc}")
    print(f"{len(TESTS) - failed}/{len(TESTS)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
