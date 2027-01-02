"""Browser sign-in and renewal against a loopback issuer and resource server."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import os
from pathlib import Path
import secrets
import shlex
import signal
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import build_opener, HTTPSHandler, ProxyHandler

WINDOWS = os.name == "nt"
# How a program that stopped itself ended.
ABORTED = 0xC0000409 if WINDOWS else -signal.SIGABRT


def certificates():
    def openssl(*args):
        subprocess.run(["openssl", *args], check=True, capture_output=True)

    # The key identifiers are explicit: LibreSSL's openssl adds none by default, and
    # Python's strict verification rejects a chain without them.
    Path("extensions").write_text(
        "[ca]\nbasicConstraints=critical,CA:true\nkeyUsage=critical,keyCertSign\n"
        "subjectKeyIdentifier=hash\n"
        "[req]\ndistinguished_name=dn\n[dn]\n"
        "[server]\nbasicConstraints=critical,CA:false\nsubjectAltName=IP:127.0.0.1\n"
        "extendedKeyUsage=serverAuth\nkeyUsage=digitalSignature,keyEncipherment\n"
        "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n"
    )
    openssl("req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256",
            "-days", "2", "-subj", "/CN=ob fixture CA", "-config", "extensions",
            "-extensions", "ca", "-keyout", "ca.key", "-out", "ca.pem")
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-sha256",
            "-subj", "/CN=127.0.0.1", "-keyout", "server.key", "-out", "server.csr")
    openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-set_serial", "2", "-days", "1", "-sha256", "-extfile", "extensions",
            "-extensions", "server", "-out", "server.pem")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body=None, **headers):
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name, value)
        data = b"" if body is None else json.dumps(body).encode()
        self.send_header("Content-Length", str(len(data)))
        if data:
            self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        path = urlsplit(self.path)
        if path.path == "/authorize":
            query = parse_qs(path.query)
            assert query["client_id"] == ["public-client"]
            assert query["code_challenge_method"] == ["S256"]
            self.server.state.events.append("authorize")
            callback = query["redirect_uri"][0]
            self.reply(302, Location=callback + "?" + urlencode({
                "code": "fixture-code", "state": query["state"][0]
            }))
        elif path.path == "/me":
            token, *more = self.headers.get_all("Authorization", [None])
            self.server.state.events.append(token)
            if more:
                self.server.state.events.append("more than one Authorization header")
            state = self.server.state
            wait, state.delay_one_request = state.delay_one_request, None
            if wait:
                arrived, release = wait
                arrived.set()
                assert release.wait(15)
            if token == "Bearer " + self.server.state.accepted:
                self.reply(204)
            else:
                self.reply(401, **{"WWW-Authenticate": 'Bearer error="invalid_token"'})
        elif path.path == "/obi.json":
            self.reply(200, {"openbindings": "0.2.0", "operations": {"one": {}}})
        else:
            self.server.state.events.append("unexpected GET")
            self.reply(404)

    def do_POST(self):
        state = self.server.state
        if self.path in ("/reserve", "/pay", "/tell"):
            self.step(state)
            return
        form = parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        if self.path != "/token" or form.get("client_id") != ["public-client"]:
            state.events.append("unexpected destination or client")
            self.reply(400)
        elif form.get("grant_type") == ["authorization_code"]:
            assert form["code"] == ["fixture-code"] and form["code_verifier"]
            state.events.append("code")
            self.reply(200, {"access_token": state.initial_access, "refresh_token": state.first})
        elif form == {"grant_type": ["refresh_token"], "client_id": ["public-client"],
                      "refresh_token": [state.expected]}:
            state.events.append("refresh")
            if state.hold_exchange:
                arrived, release = state.hold_exchange
                arrived.set()
                assert release.wait(15)
                if not state.answers_held:
                    return
            status, body = state.response
            if status == 307:
                self.reply(status, Location=self.server.trap)
            elif status:
                self.reply(status, body)
            # Status zero closes the connection without a response.
        else:
            state.events.append("unexpected form")
            self.reply(400)


    def step(self, state):
        """Only a payment needs a login, and nobody can be told of it."""
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        login = self.headers.get("Authorization")
        state.events.append((self.path, login))
        if self.path == "/tell" and state.fail_tell_after:
            # Either branch can arrive first. Fail only once the other request
            # is waiting for its reply, or the graph can stop before it starts.
            asked, failed = state.fail_tell_after
            assert asked.wait(10)
            self.reply(500, {})
            failed.set()
            return
        if self.path == "/pay" and login != "Bearer " + state.accepted:
            self.reply(401, **{"WWW-Authenticate": 'Bearer error="invalid_token"'})
        else:
            self.reply(500 if self.path == "/tell" else 200, {})


class State:
    def __init__(self):
        self.first = secrets.token_urlsafe(32)
        self.rotated = secrets.token_urlsafe(32)
        self.expected = self.first
        self.initial_access = self.accepted = "access-one"
        self.events = []
        self.delay_one_request = None
        self.fail_tell_after = None
        self.hold_exchange = None
        self.answers_held = False
        self.response = (400, {"error": "invalid_grant"})

    def saw(self, *events):
        assert self.events == list(events), "unexpected browser, grant or resource request"
        self.events.clear()


class LoopbackServer(ThreadingHTTPServer):
    def server_bind(self):  # HTTPServer also looks up the host's name
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def server(stack, state, tls):
    port = (19905 if tls else 19906) if os.environ.get("OB_TEST_REFUSAL_PORTS") else 0
    instance = LoopbackServer(("127.0.0.1", port), Handler)
    stack.callback(instance.server_close)
    instance.state = state
    if tls:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain("server.pem", "server.key")
        instance.socket = context.wrap_socket(instance.socket, server_side=True)
    threading.Thread(target=instance.serve_forever, daemon=True).start()
    stack.callback(instance.shutdown)
    url = ("https" if tls else "http") + "://127.0.0.1:" + str(instance.server_port)
    instance.trap = url + "/other"
    return url


def exercise(binary, stack, scenario):
    certificates()
    state = State()
    issuer = server(stack, state, True)
    api = server(stack, state, False)
    doc = "service.obi.json"
    invoke = ["invoke", doc, "me"]
    config = Path("config").resolve()
    support = Path(__file__).resolve().parent
    env = dict(os.environ, OB_CONFIG_DIR=str(config), SSL_CERT_FILE=str(Path("ca.pem").resolve()),
               BROWSER=shlex.join([sys.executable, __file__, "browser"]))
    env.pop("SSL_CERT_DIR", None)
    renewals = [state.first.encode(), state.rotated.encode()]
    invalid_access = "bad token " + secrets.token_urlsafe(24)
    protected = [*renewals, invalid_access.encode(), b"access-one", b"access-two",
                 b"access-three", b"still-expired"]

    def ob(*args, steps=None, code=0, limit_file_size=False, stdin=b"", interrupt=None, record=None):
        command = [binary, "--exact", "oauth_renewal::cli", "--nocapture", "--quiet"]
        options = dict(env, OB_TEST_RENEWAL_ARGS=json.dumps(["ob", *args]))
        if record:
            options["OB_TEST_LOOPBACK_RECORD"] = str(record.resolve())
        if limit_file_size:
            command = [sys.executable, __file__, "limit-file-size", *command]
        if steps is not None:
            command = [sys.executable, str(support / ("service_console.py" if WINDOWS else "service_terminal.py")), *command]
            options["OB_SERVICE_TTY_STEPS"] = json.dumps(steps)
        flags = 0
        press = Path("ctrl-c").resolve()
        if interrupt and WINDOWS:
            # All that is in a console hears its Ctrl-C, so this has one of its own.
            command = [sys.executable, str(support / "press_ctrl_c.py"), str(press), *command]
            flags = subprocess.CREATE_NO_WINDOW
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, env=options, creationflags=flags) as child:
            try:
                if interrupt:
                    assert interrupt.wait(10)
                    if WINDOWS:
                        press.touch()
                    else:
                        child.send_signal(signal.SIGINT)
                out, err = child.communicate(input=stdin, timeout=25)
            finally:
                if child.poll() is None:
                    child.kill()
        assert all(s not in out + err for s in protected), "token in output"
        assert child.returncode == code, (args, err.decode())
        if code == ABORTED:
            return "", ""  # Killed: the next one finds nothing that it left.
        for path in Path(".").rglob("*"):
            credential = path.resolve().parent == config / "contexts" and len(path.name) == 64
            if path.is_file() and not credential:
                data = path.read_bytes()
                assert all(s not in data for s in protected), "token outside store"
        return out.decode().removeprefix("\nrunning 1 test\n"), err.decode()

    def listed(kept, name=None):
        args = ["context", "list", name or doc]
        assert ("a renewal token is kept" in " ".join(ob(*args)[0].split())) == kept
        rows = json.loads(ob(*args, "-Fjson")[0])["contexts"]
        assert any(row.get("renewalTokenKept") is True for row in rows) == kept
        for row in rows:
            assert "renewalTokenKept" not in row["context"]

    def record():
        path, = (config / "contexts").glob("?" * 64)
        # tests/install.rs has the like for Windows.
        assert WINDOWS or path.stat().st_mode & 0o777 == 0o600
        data = json.loads(path.read_bytes())
        assert all(s.decode() not in data["context"] for s in renewals)
        for grant in data.get("renewals", {}).values():
            assert "client_id" not in grant and "refresh_token" not in grant
        return path.read_bytes()

    def sign_in(yes=True, tls=True, extra=()):
        state.accepted = state.initial_access
        state.expected = state.first
        steps = [("for login? [y/N] ", "y"), ("): ", "public-client"),
                 ("once used? [Y/n] ", "" if yes else "n")]
        _, err = ob(*invoke, *extra, steps=steps)
        assert ("with a renewal token" in err) == tls
        state.saw("authorize", "code", "Bearer " + state.initial_access)
        listed(yes and tls)
        return err

    spec = {"openapi": "3.1.0", "info": {"title": "Fixture", "version": "1"},
            "servers": [{"url": api}], "security": [{"login": []}],
            "paths": {"/me": {"get": {"operationId": "me",
                                     "responses": {"204": {"description": "Done"}}}}},
            "components": {"securitySchemes": {"login": {"type": "oauth2", "flows": {
                "authorizationCode": {"authorizationUrl": issuer + "/authorize",
                                      "tokenUrl": issuer + "/token", "scopes": {}}}}}}}
    if scenario in ("a_rejected_step_of_a_graph", "no_renewal_after_a_graph_has_stopped"):
        for step, security in [("reserve", []), ("pay", [{"login": []}]), ("tell", [])]:
            spec["paths"]["/" + step] = {"post": {"operationId": step, "security": security,
                "responses": {"200": {"description": "Done", "content": {
                    "application/json": {"schema": {"type": "object"}}}}}}}
    def source(*flags):
        Path("service.json").write_text(json.dumps(spec))
        return ob("source", "add", doc, "api", "--from", "service.json", *flags)[1]

    ob("init", doc)
    source("--pull")
    warning = "could not renew the stored credential for api. Its renewal token was removed. Sign in again or replace the credential with ob context set"

    if scenario == "a_folder_of_roots":
        # What ob has read has no such operation. Without the root it reads nothing, and
        # where a folder is given it does not take the system's roots instead.
        del env["SSL_CERT_FILE"]
        Path("roots").mkdir()
        Path("roots/fixture.pem").write_bytes(Path("ca.pem").read_bytes())
        Path("none").mkdir()
        for folder, says in ((None, "its certificate could not be verified"),
                             ("none", "cannot start the HTTP client"),
                             ("roots", 'no operation named "absent"')):
            if folder:
                env["SSL_CERT_DIR"] = str(Path(folder).resolve())
            _, err = ob("invoke", issuer + "/obi.json", "absent", code=2)
            assert says in err, (folder, err)
        return

    if scenario == "one_grant_for_two_scheme_names":
        schemes = spec["components"]["securitySchemes"]
        code = schemes["login"]["flows"]["authorizationCode"]
        code["scopes"] = {"read": "Read"}
        schemes["alias"] = {"type": "oauth2", "flows": {"implicit": {
            "authorizationUrl": code["authorizationUrl"], "scopes": {"read": "Read"}}}}
        spec["security"] = [{"alias": [], "login": ["read"]}]
        source("--replace")
        _, err = ob(*invoke, steps=[("[y/N] ", "y"), ("): ", "public-client"),
                                    ("once used? [Y/n] ", "n")])
        assert err.count("[y/N] ") == 1
        state.saw("authorize", "code", "Bearer access-one")
        return

    if scenario == "combined_scopes_without_sign_in":
        # A second scheme in the same requirement redeems codes elsewhere, so no
        # single sign-in covers both. Only the credential prompt remains.
        schemes = spec["components"]["securitySchemes"]
        schemes["login"]["flows"]["authorizationCode"]["scopes"] = {"read": "Read", "write": "Write"}
        schemes["zebra"] = json.loads(json.dumps(schemes["login"]))
        schemes["zebra"]["flows"]["authorizationCode"]["tokenUrl"] = issuer + "/other"
        spec["security"] = [{"login": ["read"], "zebra": ["write"]}]
        source("--replace")
        _, err = ob(*invoke, steps=[("not echoed):", "access-one"), ("once used? [Y/n] ", "n")])
        assert err.count("not echoed):") == 1
        assert "[y/N]" not in err and "Sign in through your browser" not in err
        assert ("No single sign-in is established for these permissions. Use a credential that "
                "covers them all or contact the service administrator.") in " ".join(err.split())
        state.saw("Bearer access-one")
        return
    if scenario.startswith("refused_alias_replaced_"):
        # Two schemes in one requirement share one sign-in. A refused token stored
        # by hand under either name is asked for and replaced there, whichever name
        # the challenge prefers, so no refused alias stays beside the new token.
        name = scenario.removeprefix("refused_alias_replaced_")
        other = {"login": "zebra", "zebra": "login"}[name]
        schemes = spec["components"]["securitySchemes"]
        schemes["zebra"] = json.loads(json.dumps(schemes["login"]))
        spec["security"] = [{"login": [], "zebra": []}]
        source("--replace")
        refused = "refused-" + secrets.token_urlsafe(24)
        protected.append(refused.encode())
        context = {"credentials": {api: {name: refused}}}
        ob("context", "set", doc, "api", "-", stdin=json.dumps(context).encode())
        steps = [(f"for {name}? [y/N] ", "y"), ("): ", "public-client"),
                 ("once used? [Y/n] ", "")]
        _, err = ob(*invoke, steps=steps)
        assert "with a renewal token" in err and f"for {other}?" not in err
        state.saw("Bearer " + refused, "authorize", "code", "Bearer access-one")
        stored = json.loads(json.loads(record())["context"])
        assert stored["credentials"] == {api: {name: "access-one"}}
        listed(True)
        ob(*invoke, "--no-input")
        state.saw("Bearer access-one")
        return

    @contextmanager
    def delayed_rejection(*, warns=False):
        arrived, release = threading.Event(), threading.Event()
        state.delay_one_request = arrived, release
        with ThreadPoolExecutor(max_workers=1) as pool:
            waiting = pool.submit(ob, *invoke, "--no-input", code=3)
            try:
                assert arrived.wait(10)
                state.saw("Bearer access-one")
                yield
            finally:
                release.set()
            _, err = waiting.result()
            assert err.count(warning) == int(warns)

    if scenario == "sign_in_before_another_question":
        # The token of the sign-in is part of the second answer too, so its
        # renewal token is stored with it, whichever answer is stored.
        signing_in = [("for login? [y/N] ", "y"), ("): ", "public-client"),
                      ("once used? [Y/n] ", "y"), ("approval: ", "granted")]
        for second in ["y", "n"]:
            env["OB_TEST_APPROVAL"] = "1"
            _, err = ob(*invoke, steps=[*signing_in, ("once used? [Y/n] ", second)])
            del env["OB_TEST_APPROVAL"]
            assert err.count("with a renewal token") == 2
            state.saw("authorize", "code", "Bearer access-one")
            listed(True)
            assert renewals[0] in record()
            stored = json.loads(json.loads(record())["context"])
            assert stored["credentials"] == {api: {"login": "access-one"}}
            assert ("approval" in stored) == (second == "y")
            if second == "y":
                # It renews the token as the one of a single answer does.
                state.accepted = "access-two"
                state.response = (200, {"access_token": "access-two"})
                ob(*invoke, "--no-input")
                state.saw("Bearer access-one", "refresh", "Bearer access-two")
                state.accepted = state.initial_access
            ob("context", "remove", doc, "api")
        return

    if scenario == "source_choice_beside_a_missing_login":
        spec["components"]["securitySchemes"]["gone"] = {"$ref": "https://docs.example/schemes.json#/gone"}
        spec["security"] = [{"gone": []}, {"login": []}]
        source("--replace")
    if scenario == "calls_through_a_shortcut":
        ob("shortcut", "add", "svc", doc)
        invoke = ["invoke", "svc", "me"]
    def ready_for_renewal():
        sign_in()
        state.accepted = "access-two"
        state.response = (200, {"access_token": state.accepted, "refresh_token": state.rotated})

    # A sign-in for a file covers the calls present when it was given.
    # Install the graph before signing in for scenarios that invoke one.
    if scenario not in ("browser_sign_in_and_renewal", "two_steps_of_a_graph",
                        "a_rejected_step_of_a_graph", "no_renewal_after_a_graph_has_stopped"):
        ready_for_renewal()
    if scenario.startswith("source_choice_"):
        # A login stored for every operation that this one does not offer. Only
        # a person takes another, and the renewal after a 401 keeps that one.
        ob("context", "set", doc, "api", "--all-operations", "-",
           stdin=b'{"security":["elsewhere"]}')
        listed(True)
        ob(*invoke, "--no-input", code=3)
        state.saw()
        ob(*invoke, steps=[("Use it? [y/N]", "y"), ("3) do not store", "3")])
        state.saw("Bearer access-one", "refresh", "Bearer access-two")
        listed(True)
        return
    if scenario == "calls_through_a_shortcut":
        folder = Path("record")
        folder.mkdir()

        @contextmanager
        def begun(code=0):
            """A call that resolved its shortcut and is about to read its sign-in."""
            (folder / "hold-begin").touch()
            with ThreadPoolExecutor(max_workers=1) as pool:
                waiting = pool.submit(ob, *invoke, "--no-input", code=code, record=folder)
                while not (folder / "held").exists():
                    assert not waiting.done(), waiting.result()
                    time.sleep(.005)
                try:
                    yield
                finally:
                    (folder / "held").unlink()
                waiting.result()

        def nothing_stored():
            assert not list((config / "contexts").glob("?" * 64)), "it came back"

        def renews(access, previous):
            state.accepted, state.expected = access, state.first if previous == "access-one" else state.rotated
            state.response = (200, {"access_token": access, "refresh_token": state.rotated})
            ob(*invoke, "--no-input")
            state.saw("Bearer " + previous, "refresh", "Bearer " + access)

        # The renewal of another call counts, also where only the access token is new.
        with begun():
            renews("access-two", "access-one")
        state.saw("Bearer access-two")
        with begun():
            state.accepted, state.expected = "access-three", state.rotated
            state.response = (200, {"access_token": "access-three"})
            ob(*invoke, "--no-input")
            state.saw("Bearer access-two", "refresh", "Bearer access-three")
        state.saw("Bearer access-three")

        # A shortcut is resolved once. Removing it leaves the login on the file.
        with begun():
            ob("shortcut", "remove", "svc")
            listed(True)
        state.saw("Bearer access-three")
        ob("shortcut", "add", "svc", doc)
        ob(*invoke, "--no-input")
        state.saw("Bearer access-three")

        # A renewal that is killed as it writes leaves no token behind.
        ob("context", "remove", doc, "api")
        sign_in()
        state.accepted, state.expected = "access-two", state.first
        state.response = (200, {"access_token": "access-two"})
        for at in (1, 2):
            (folder / "stop-at").write_text(str(at))
            ob(*invoke, "--no-input", code=ABORTED, record=folder)
            (folder / "stop-at").unlink()
            assert list((config / "contexts").glob(".ob-*"))
            ob("context", "list")
            state.events.clear()

        # What a person removes is neither used nor written again: before the
        # call sends anything, while its request is out, and while ob asks.
        with begun(code=3):
            ob("context", "remove", doc, "api")
        state.saw()
        nothing_stored()
        sign_in()
        state.accepted, state.expected = "access-two", state.first
        with delayed_rejection():
            ob("context", "remove", doc, "api")
        state.saw()
        nothing_stored()
        run = ["env", "OB_TEST_RENEWAL_ARGS=" + json.dumps(["ob", "context", "remove", doc, "api"]),
               binary, "--exact", "oauth_renewal::cli", "--nocapture", "--quiet"]
        for asked in ("login", "keep"):
            sign_in()
            state.accepted, state.expected = "access-two", state.first
            state.response, state.initial_access = (400, {}), "access-two"
            steps = [("for login? [y/N] ", "y"),
                     ("): ", {"run": run, "reply": "public-client"} if asked == "login" else "public-client"),
                     ("once used? [Y/n] ", {"run": run, "reply": "y"})]
            sent = ["Bearer access-one", "refresh", "authorize", "code"]
            if asked == "login":
                _, err = ob(*invoke, steps=steps[:2], code=3)
                assert "was removed while ob asked, so ob ended the call" in err
            else:
                _, err = ob(*invoke, steps=steps)
                assert "was not stored because" in err
                sent.append("Bearer access-two")
            state.saw(*sent)
            nothing_stored()
            state.initial_access = "access-one"
        sign_in()
        state.accepted, state.expected = "access-two", state.first
        with delayed_rejection():
            ob("shortcut", "remove", "svc")
            listed(True)
            ob("context", "remove", doc, "api")
        state.saw()
        nothing_stored()
        return
    if scenario == "rejected_concurrent_retry":
        with delayed_rejection():
            ob(*invoke, "--no-input")
            state.saw("Bearer access-one", "refresh", "Bearer access-two")
            saved = record()
            digest = hashlib.sha256(b"access-one").hexdigest()
            assert list(json.loads(saved)["renewed_from"].values()) == [digest]
            assert b"access-one" not in saved
            state.accepted = "access-three"
        state.saw("Bearer access-two")
        listed(True)
        state.expected = state.rotated
        state.response = (200, {"access_token": state.accepted})
        ob(*invoke, "--no-input")
        state.saw("Bearer access-two", "refresh", "Bearer access-three")

        # Across two renewals, only the most recent predecessor may be reused,
        # and a call two renewals behind spends nothing.
        ob("context", "remove", doc, "api")
        sign_in()
        state.accepted = "access-two"
        with delayed_rejection():
            for sent, current in [("access-one", "access-two"), ("access-two", "access-three")]:
                state.accepted = current
                state.response = (200, {"access_token": current})
                ob(*invoke, "--no-input")
                state.saw("Bearer " + sent, "refresh", "Bearer " + current)
            state.response = (400, {})
        state.saw()
        listed(True)
        return
    if scenario == "two_steps_of_a_graph":
        # Both steps have sent the login that is no longer good. One of them renews it
        # and holds the store's lock meanwhile. The other waits for it in the same ob,
        # and then takes what the first one got.
        graph = json.loads(Path(doc).read_text())
        graph["operations"]["both"] = {}
        graph["sources"]["graphs"] = {"kind": "local.operation-graph.r1"}
        graph["bindings"]["both.graph"] = {"operation": "both", "source": "graphs", "data": {
            "nodes": {"one": {"operation": "me"}, "two": {"operation": "me"}},
            "edges": [["$input", "one"], ["$input", "two"], ["one", "$output"], ["two", "$output"]]}}
        Path(doc).write_text(json.dumps(graph))
        ready_for_renewal()
        asked, answer_first = threading.Event(), threading.Event()
        exchange, answer_exchange = threading.Event(), threading.Event()
        state.delay_one_request = asked, answer_first
        state.hold_exchange, state.answers_held = (exchange, answer_exchange), True
        with ThreadPoolExecutor(max_workers=1) as pool:
            waiting = pool.submit(ob, "invoke", doc, "both", "--no-input")
            try:
                assert asked.wait(10) and exchange.wait(10)
                state.saw("Bearer access-one", "Bearer access-one", "refresh")
                answer_first.set()
                time.sleep(1)
                assert not waiting.done() and not state.events
            finally:
                answer_first.set()
                answer_exchange.set()
            waiting.result()
        state.saw("Bearer access-two", "Bearer access-two")
        assert renewals[1] in record() and renewals[0] not in record()
        listed(True)
        return
    if scenario == "a_rejected_step_of_a_graph":
        graph = json.loads(Path(doc).read_text())
        graph["operations"]["order"] = {}
        graph["sources"]["graphs"] = {"kind": "local.operation-graph.r1"}
        graph["bindings"]["order.graph"] = {"operation": "order", "source": "graphs", "data": {
            "nodes": {"reserve": {"operation": "reserve"}, "pay": {"operation": "pay"}, "tell": {"operation": "tell"}},
            "edges": [["$input", "reserve"], ["reserve", "pay"], ["pay", "tell"]]}}
        Path(doc).write_text(json.dumps(graph))
        ready_for_renewal()

        def order():
            _, err = ob("invoke", doc, "order", "--no-input", "-Fjson", code=1)
            return json.loads(err.splitlines()[-1])["graph"]

        # The rejected request is sent once more, with the renewed login, and counts
        # as one call. Neither the step in front nor the failed one is repeated.
        report = order()
        state.saw(("/reserve", None), ("/pay", "Bearer access-one"), "refresh",
                  ("/pay", "Bearer access-two"), ("/tell", None))
        assert report["askedAgain"] == ["pay"], report
        assert report["calls"] == {"reserve": {"completed": 1}, "pay": {"completed": 1},
                                   "tell": {"mayHaveActed": 1}}, report
        # Without a new login it is not sent again.
        state.accepted, state.expected = "access-three", state.rotated
        state.response = (400, {"error": "invalid_grant"})
        report = order()
        state.saw(("/reserve", None), ("/pay", "Bearer access-two"), "refresh")
        assert report["calls"] == {"reserve": {"completed": 1}, "pay": {"noEffect": 1}}, report
        assert "askedAgain" not in report, report
        # Nor a third time, if the service rejects the new login too.
        ob("context", "remove", doc, "api")
        sign_in()
        state.accepted = "access-three"
        state.response = (200, {"access_token": "access-two", "refresh_token": state.rotated})
        report = order()
        state.saw(("/reserve", None), ("/pay", "Bearer access-one"), "refresh",
                  ("/pay", "Bearer access-two"))
        assert report["calls"] == {"reserve": {"completed": 1}, "pay": {"noEffect": 1}}, report
        assert report["askedAgain"] == ["pay"], report
        return
    if scenario == "no_renewal_after_a_graph_has_stopped":
        # One branch fails while the other waits for its answer. That answer then
        # rejects the login. Nothing is asked again, and no login is renewed for it.
        graph = json.loads(Path(doc).read_text())
        graph["operations"]["both"] = {}
        graph["sources"]["graphs"] = {"kind": "local.operation-graph.r1"}
        graph["bindings"]["both.graph"] = {"operation": "both", "source": "graphs", "data": {
            "nodes": {"look": {"operation": "me"}, "tell": {"operation": "tell"}},
            "edges": [["$input", "look"], ["$input", "tell"]]}}
        Path(doc).write_text(json.dumps(graph))
        ready_for_renewal()
        asked, answer = threading.Event(), threading.Event()
        state.delay_one_request = asked, answer
        failed = threading.Event()
        state.fail_tell_after = asked, failed
        with ThreadPoolExecutor(max_workers=1) as pool:
            waiting = pool.submit(ob, "invoke", doc, "both", "--no-input", "-Fjson", code=1)
            try:
                assert asked.wait(10)
                assert failed.wait(10)
                assert ("/tell", None) in state.events
                time.sleep(1)
                assert not waiting.done()
            finally:
                answer.set()
            _, err = waiting.result()
        assert sorted(state.events, key=str) == [("/tell", None), "Bearer access-one"], state.events
        report = json.loads(err.splitlines()[-1])["graph"]
        assert report["node"] == "tell" and "askedAgain" not in report, report
        assert report["calls"] == {"look": {"noEffect": 1}, "tell": {"mayHaveActed": 1}}, report
        return
    if scenario == "hand_set_during_call":
        def hand_set(access, *flags):
            context = {"credentials": {api: {"login": access}}}
            return ob("context", "set", doc, "api", "-", *flags, stdin=json.dumps(context).encode())

        with delayed_rejection():
            # Even writing the same renewed value by hand clears its provenance.
            ob(*invoke, "--no-input")
            state.saw("Bearer access-one", "refresh", "Bearer access-two")
            before = record()
            _, preview = hand_set("access-two", "--dry-run")
            assert "would store" in preview and record() == before
            hand_set("access-two")
            # The equal access value retains its renewal. The late caller sent
            # another credential, so it neither sends the hand-set value nor
            # spends the renewal token kept beside it.
            state.expected = state.rotated
            state.response = (400, {})
        state.saw()
        listed(True)

        ob("context", "remove", doc, "api")
        sign_in()
        state.accepted = "access-two"
        with delayed_rejection():
            hand_set(state.accepted)
        state.saw()
        listed(False)
        return
    if scenario == "sign_in_during_call":
        with delayed_rejection():
            ob(*invoke, "--no-input")
            state.saw("Bearer access-one", "refresh", "Bearer access-two")
            # Explicit context bypasses the stored sign-in. Even an equal
            # answer may not replace a grant that this call never observed.
            Path("empty.json").write_text("{}")
            state.initial_access = "access-two"
            state.first = state.expected = secrets.token_urlsafe(32)
            renewals.append(state.first.encode())
            protected.append(state.first.encode())
            before = record()
            err = sign_in(extra=("--context", "@empty.json"))
            assert "was not stored because" in err and record() == before
            # Replace it deliberately. Even if the issuer repeats the access
            # value, the previous renewal no longer owns it.
            ob("context", "remove", doc, "api")
            state.first = state.expected = secrets.token_urlsafe(32)
            renewals.append(state.first.encode())
            protected.append(state.first.encode())
            err = sign_in()
            assert "was not stored because" not in err
            fresh = record()
            assert renewals[-1] in fresh and all(s not in fresh for s in renewals[:-1])
            assert "renewed_from" not in json.loads(fresh)
            state.response = (400, {})
        # The late caller neither spends nor removes the new sign-in's renewal token.
        state.saw()
        assert record() == fresh
        listed(True)
        return
    if scenario in ("timeout_during_renewal", "interrupt_during_renewal"):
        arrived, release = threading.Event(), threading.Event()
        state.hold_exchange = arrived, release
        try:
            if scenario == "timeout_during_renewal":
                _, err = ob(*invoke, "--timeout", "2s", "--no-input", code=1)
            else:
                _, err = ob(*invoke, "--no-input", interrupt=arrived, code=130)
            assert arrived.is_set() and err.count(warning) == 1
        finally:
            release.set()
        state.saw("Bearer access-one", "refresh")
        listed(False)
        return
    if scenario == "oversized_sign_in":
        # One that no store of this size can keep is used, and ob says so
        # instead of the question whether to store it.
        before = record()
        room = len(before)
        env["OB_TEST_RECORD_LIMIT"] = str(room)
        state.initial_access = "access-one" + "a" * room
        protected.append(state.initial_access.encode())
        state.accepted = state.initial_access
        state.expected = state.first
        Path("empty.json").write_text("{}")
        _, err = ob(*invoke, "--context", "@empty.json",
                    steps=[("for login? [y/N] ", "y"), ("): ", "public-client")])
        assert "the answer for source api serves this call alone: the context for" in err
        assert f"the context store holds at most {room} in one" in err and "Store this" not in err
        state.saw("authorize", "code", "Bearer " + state.initial_access)
        assert record() == before

        # Of one whose renewal token alone is too much, ob stores the rest. It
        # says so before it asks, or once another process took the room.
        state.initial_access = state.accepted = "access-one"
        # The store can omit optional carry-over terms before it needs
        # to leave out a renewal. Test the actual one-byte boundary.
        compact = json.loads(before)
        compact.pop("terms", None)
        room = len(json.dumps(compact, separators=(",", ":"), ensure_ascii=False).encode())
        left = "the renewal token for api is not stored: with it the record would take "
        Path("choice.json").write_text('{"security":["login"]}')
        choose = ["ob", "context", "set", doc, "api", "--operation", "me", "@choice.json"]
        run = "import os, subprocess, sys; os.environ['OB_TEST_RENEWAL_ARGS'] = sys.argv[1]; sys.exit(subprocess.call(sys.argv[2:]))"
        choose = [sys.executable, "-c", run, json.dumps(choose),
                  binary, "--exact", "oauth_renewal::cli", "--nocapture", "--quiet"]
        for limit, answer in [(room - 1, "y"), (room, {"run": choose, "reply": "y"})]:
            ob("context", "remove", doc, "api")
            env["OB_TEST_RECORD_LIMIT"] = str(limit)
            _, err = ob(*invoke, steps=[("for login? [y/N] ", "y"), ("): ", "public-client"),
                                        ("once used? [Y/n] ", answer)])
            asks = err.index("Store this for api" if limit < room else "Store this with a renewal token for api")
            assert err.count(left) == 1 and (err.index(left) < asks) == (limit < room)
            assert f"holds at most {limit} in one. Sign in again when the credential expires" in err
            state.saw("authorize", "code", "Bearer access-one")
            assert b"access-one" in record() and len(record()) <= limit
            listed(False)
        return
    if scenario == "oversized_rotation":
        env["OB_TEST_RECORD_LIMIT"] = "2500"
        state.response = (200, {"access_token": state.accepted, "refresh_token": state.rotated * 64})
        _, err = ob(*invoke, "--no-input", "-Fjson")
        assert err.count("could not keep the renewal token for api") == 1 and warning not in err
        state.saw("Bearer access-one", "refresh", "Bearer access-two")
        assert b"access-two" in record() and all(s not in record() for s in renewals)
        listed(False)
        ob(*invoke, "--no-input")
        state.saw("Bearer access-two")

        # When the access-only record fits exactly, the optional digest must
        # not crowd it out. A waiting caller then has no shortcut.
        plain = json.loads(record())
        del plain["renewed_from"]
        plain_size = len(json.dumps(plain, separators=(",", ":")).encode())
        ob("context", "remove", doc, "api")
        sign_in()
        state.accepted = "access-two"
        limit = len(record())
        env["OB_TEST_RECORD_LIMIT"] = str(limit)
        # Lengthen only the access token to fill the space once used by renewal.
        state.accepted += "a" * (limit - plain_size)
        protected.append(state.accepted.encode())
        state.response = (200, {"access_token": state.accepted, "refresh_token": state.rotated * 64})
        _, err = ob(*invoke, "--no-input")
        assert "could not keep the renewal token for api" in err and warning not in err
        state.saw("Bearer access-one", "refresh", "Bearer " + state.accepted)
        assert len(record()) == limit and "renewed_from" not in json.loads(record())

        # A renewed credential that has no room at all is not stored, and ob says
        # that the renewal is gone and what to do.
        ob("context", "remove", doc, "api")
        sign_in()
        state.accepted = "access-two" + "b" * limit
        protected.append(state.accepted.encode())
        state.response = (200, {"access_token": state.accepted, "refresh_token": state.rotated})
        _, err = ob(*invoke, "--no-input", code=3)
        assert err.count(warning) == 1
        state.saw("Bearer access-one", "refresh")
        assert b"access-one" in record() and all(s not in record() for s in renewals)
        return
    if scenario == "renewal_without_local_preflight":
        env["OB_TEST_NO_LOCAL_PREFLIGHT"] = "1"
        before = record()
        _, err = ob(*invoke, "--no-input", code=3)
        assert warning not in err and record() == before
        state.saw("Bearer access-one")
        return

    # Accept storage, then receive another challenge before the answer is used.
    fallback = [("for login? [y/N] ", "n"), ("not echoed):", ""), ("not echoed):", "")]
    state.accepted = "expired"
    ob(*invoke, steps=[("for login? [y/N] ", "y"), ("): ", "public-client"),
                       ("once used? [Y/n] ", "y"), *fallback], code=3)
    state.saw("authorize", "code", "Bearer access-one")
    listed(False)
    sign_in(False)
    assert not list((config / "contexts").glob("?" * 64))
    sign_in()
    assert renewals[0] in record()

    # Explicit context, even with the same access token, cannot use the grant.
    later = {"credentials": {api: {"login": "access-one"}}, "security": ["login"],
             "tokenUrl": issuer + "/other", "client_id": "later-client"}
    later = json.dumps(later).encode()
    state.accepted = "access-two"
    ob(*invoke, "--context", "-", "--no-input", "-Fjson", code=3, stdin=later)
    state.saw("Bearer access-one")
    # Updating unrelated context cannot retarget the grant either.
    ob("context", "set", doc, "api", "-", stdin=later)
    registration, = (config / "oauth-client-ids").iterdir()
    registration.write_text("different-client")
    ob(*invoke, "--preflight", "--no-input")
    state.saw()
    state.response = (200, {"access_token": "access-two", "refresh_token": state.rotated})
    ob(*invoke, "--no-input", "-Fjson")
    state.saw("Bearer access-one", "refresh", "Bearer access-two")
    assert renewals[1] in record() and renewals[0] not in record()
    state.expected = state.rotated
    state.accepted = "access-three"
    state.response = (200, {"access_token": state.accepted})
    ob(*invoke, "--no-input")
    state.saw("Bearer access-two", "refresh", "Bearer access-three")
    assert renewals[1] in record()

    # Both processes sent access-three. Deliver the first one's 401 after the
    # other process has rotated the credential and finished its retry.
    fresh = secrets.token_urlsafe(24)
    protected.append(fresh.encode())
    state.accepted = fresh
    state.response = (200, {"access_token": fresh, "refresh_token": state.first})
    arrived, release = threading.Event(), threading.Event()
    state.delay_one_request = arrived, release
    with ThreadPoolExecutor(max_workers=1) as pool:
        waiting = pool.submit(ob, *invoke, "--no-input")
        try:
            assert arrived.wait(10)
            ob(*invoke, "--no-input", "-Fjson")
        finally:
            release.set()
        waiting.result()
    state.saw("Bearer access-three", "Bearer access-three", "refresh", "Bearer " + fresh,
              "Bearer " + fresh)
    state.expected = state.first

    state.accepted = "expired"
    state.response = (400, {"error": "invalid_grant", "error_description": state.rotated})

    def failed_renewal(**options):
        _, err = ob(*invoke, steps=fallback, code=3, **options)
        assert err.count(warning) == 1
        assert err.index(warning) < err.index("needs different context") < err.index("Sign in through your browser")

    failed_renewal()
    state.saw("Bearer " + fresh, "refresh")
    listed(False)
    assert all(s not in record() for s in renewals)

    for status, body in [(200, {"refresh_token": state.first}), (0, None), (307, None),
                         (200, {"access_token": "still-expired", "refresh_token": state.rotated})]:
        ob("context", "remove", doc, "api")
        sign_in()
        state.accepted = "expired"
        state.response = (status, body)
        failed_renewal()
        retry = ["Bearer still-expired"] if body and "access_token" in body else []
        state.saw("Bearer access-one", "refresh", *retry)
        listed(False)
        assert all(s not in record() for s in renewals)

    ob("context", "remove", doc, "api")
    sign_in()
    state.accepted = "expired"
    state.response = (200, {"access_token": invalid_access, "refresh_token": state.rotated})
    failed_renewal()
    state.saw("Bearer access-one", "refresh")
    listed(False)
    assert all(s not in record() for s in renewals)
    assert invalid_access.encode() not in record()
    # The next invocation still has a sendable access token and offers sign-in.
    _, err = ob(*invoke, steps=fallback, code=3)
    assert warning not in err
    state.saw("Bearer access-one")

    # The grant is already spent when atomic replacement of the record fails.
    # Windows has no such limit for a test to set.
    if not WINDOWS:
        ob("context", "remove", doc, "api")
        sign_in()
        state.accepted = fresh
        state.response = (200, {"access_token": fresh, "refresh_token": state.rotated * 128})
        failed_renewal(limit_file_size=True)
        assert fresh.encode() not in record()
        state.saw("Bearer access-one", "refresh")
        listed(False)
        assert all(s not in record() for s in renewals)

    ob("context", "remove", doc, "api")
    sign_in()
    Path("copy.obi.json").write_bytes(Path(doc).read_bytes())
    ob("invoke", "copy.obi.json", "me", "--no-input", code=3)
    state.saw()
    listed(False, "copy.obi.json")
    # Move the document and accept the existing relocation prompt.
    Path(doc).rename("moved.obi.json")
    ob("invoke", "moved.obi.json", "me", steps=[("Move it to moved.obi.json? [y/N] ", "y")])
    listed(True, "moved.obi.json")
    state.saw("Bearer access-one")
    ob("context", "remove", "moved.obi.json", "api")
    assert not list((config / "contexts").glob("?" * 64))
    Path("moved.obi.json").rename(doc)

    sign_in()
    # Another version of the same service keeps the token and not its renewal.
    spec["info"]["version"] = "2"
    told = source("--replace", "--keep-context")
    assert "the renewal token stored for source api is not kept" in told, told
    listed(False)
    assert all(s not in record() for s in renewals)
    ob(*invoke, "--no-input")
    state.saw("Bearer access-one")
    ob("context", "remove", doc, "api")
    sign_in()
    flow = spec["components"]["securitySchemes"]["login"]["flows"]["authorizationCode"]
    flow["tokenUrl"] = issuer + "/other"
    # Neither token goes on where people sign in for it at another place.
    source("--replace", "--keep-context")
    assert not list((config / "contexts").glob("?" * 64))
    ob(*invoke, "--no-input", code=3)
    state.saw()
    flow["tokenUrl"] = issuer + "/token"
    source("--replace")
    sign_in()
    flow["tokenUrl"] = api + "/token"
    source("--replace")
    assert not list((config / "contexts").glob("?" * 64))
    sign_in(tls=False)
    assert all(s not in record() for s in renewals)

    # The leaf is valid only for the IP address. A bad HTTPS identity cannot
    # redeem the authorization code, even with the fixture CA trusted.
    flow["tokenUrl"] = issuer.replace("127.0.0.1", "localhost") + "/token"
    source("--replace")
    _, err = ob(*invoke, steps=[("for login? [y/N] ", "y"), ("): ", "public-client"),
                               ("not echoed):", "<Ctrl-D>")], code=3)
    assert "cannot reach tokenUrl at " + issuer.replace("127.0.0.1", "localhost") in err and "its certificate could not be verified" in err
    state.saw("authorize")
    listed(False)


if __name__ == "__main__":
    if sys.argv[1] == "limit-file-size":
        import resource
        resource.setrlimit(resource.RLIMIT_FSIZE, (4096, 4096))
        signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
        os.execv(sys.argv[2], sys.argv[2:])
    elif sys.argv[1] == "browser":
        # Follow /start, the HTTPS authorization endpoint, and the loopback callback.
        client = build_opener(ProxyHandler({}), HTTPSHandler(context=ssl.create_default_context(
            cafile=os.environ["SSL_CERT_FILE"])))
        with client.open(sys.argv[2], timeout=5) as callback:
            assert callback.status == 200
    else:
        with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
            # Windows removes no folder that a program is in.
            stack.callback(os.chdir, os.getcwd())
            os.chdir(directory)
            exercise(sys.argv[1], stack, sys.argv[2])
