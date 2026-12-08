"""Browser sign-in and renewal against a loopback issuer and resource server."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import shlex
import ssl
import subprocess
import sys
import tempfile
import threading
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import build_opener, HTTPSHandler, ProxyHandler


def certificates():
    def openssl(*args):
        subprocess.run(["openssl", *args], check=True, capture_output=True)

    Path("extensions").write_text(
        "[ca]\nbasicConstraints=critical,CA:true\nkeyUsage=critical,keyCertSign\n"
        "[req]\ndistinguished_name=dn\n[dn]\n"
        "[server]\nbasicConstraints=critical,CA:false\nsubjectAltName=IP:127.0.0.1\n"
        "extendedKeyUsage=serverAuth\nkeyUsage=digitalSignature,keyEncipherment\n"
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
            token = self.headers.get("Authorization")
            self.server.state.events.append(token)
            wait = self.server.state.delay_one_request
            if wait:
                self.server.state.delay_one_request = None
                arrived, release = wait
                arrived.set()
                assert release.wait(15)
            if token == "Bearer " + self.server.state.accepted:
                self.reply(204)
            else:
                self.reply(401, **{"WWW-Authenticate": 'Bearer error="invalid_token"'})
        else:
            self.server.state.events.append("unexpected GET")
            self.reply(404)

    def do_POST(self):
        state = self.server.state
        form = parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        if self.path != "/token" or form.get("client_id") != ["public-client"]:
            state.events.append("unexpected destination or client")
            self.reply(400)
        elif form.get("grant_type") == ["authorization_code"]:
            assert form["code"] == ["fixture-code"] and form["code_verifier"]
            state.events.append("code")
            self.reply(200, {"access_token": "access-one", "refresh_token": state.first})
        elif form == {"grant_type": ["refresh_token"], "client_id": ["public-client"],
                      "refresh_token": [state.expected]}:
            state.events.append("refresh")
            status, body = state.response
            if status == 307:
                self.reply(status, Location=self.server.trap)
            elif status:
                self.reply(status, body)
            # Status zero closes the connection without a response.
        else:
            state.events.append("unexpected form")
            self.reply(400)


class State:
    def __init__(self):
        self.first = secrets.token_urlsafe(32)
        self.rotated = secrets.token_urlsafe(32)
        self.expected = self.first
        self.accepted = "access-one"
        self.events = []
        self.delay_one_request = None
        self.response = (400, {"error": "invalid_grant"})

    def saw(self, *events):
        assert self.events == list(events), "unexpected browser, grant or resource request"
        self.events.clear()


def server(stack, state, tls):
    instance = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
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


def exercise(binary, stack):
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

    def ob(*args, steps=None, code=0, limit_file_size=False, stdin=b""):
        command = [binary, "--exact", "oauth_renewal::cli", "--nocapture", "--quiet"]
        options = dict(env, OB_TEST_RENEWAL_ARGS=json.dumps(["ob", *args]))
        if limit_file_size:
            command = [sys.executable, __file__, "limit-file-size", *command]
        if steps is not None:
            command = [sys.executable, str(support / "service_terminal.py"), *command]
            options["OB_SERVICE_TTY_STEPS"] = json.dumps(steps)
        result = subprocess.run(command, input=stdin, capture_output=True,
                                env=options, timeout=25)
        assert all(s not in result.stdout + result.stderr for s in protected), "token in output"
        assert result.returncode == code, (args, result.stderr.decode())
        for path in Path(".").rglob("*"):
            credential = path.resolve().parent == config / "contexts" and len(path.name) == 64
            if path.is_file() and not credential:
                data = path.read_bytes()
                assert all(s not in data for s in protected), "token outside store"
        return result.stdout.decode().removeprefix("\nrunning 1 test\n"), result.stderr.decode()

    def listed(kept, name=doc):
        args = ["context", "list", name]
        assert ("a renewal token is kept" in ob(*args)[0]) == kept
        rows = json.loads(ob(*args, "-Fjson")[0])["contexts"]
        assert any(row.get("renewalTokenKept") is True for row in rows) == kept
        for row in rows:
            assert "renewalTokenKept" not in row["context"]

    def record():
        path, = (config / "contexts").glob("?" * 64)
        assert path.stat().st_mode & 0o777 == 0o600
        data = json.loads(path.read_bytes())
        assert all(s.decode() not in data["context"] for s in renewals)
        for grant in data.get("renewals", {}).values():
            assert "client_id" not in grant and "refresh_token" not in grant
        return path.read_bytes()

    def sign_in(yes=True, tls=True):
        state.accepted = "access-one"
        state.expected = state.first
        steps = [("for login? [y/N] ", "y"), ("): ", "public-client"),
                 ("once used? [Y/n] ", "" if yes else "n")]
        _, err = ob(*invoke, steps=steps)
        assert ("with a renewal token" in err) == tls
        state.saw("authorize", "code", "Bearer access-one")
        listed(yes and tls)

    spec = {"openapi": "3.1.0", "info": {"title": "Fixture", "version": "1"},
            "servers": [{"url": api}], "security": [{"login": []}],
            "paths": {"/me": {"get": {"operationId": "me",
                                     "responses": {"204": {"description": "Done"}}}}},
            "components": {"securitySchemes": {"login": {"type": "oauth2", "flows": {
                "authorizationCode": {"authorizationUrl": issuer + "/authorize",
                                      "tokenUrl": issuer + "/token", "scopes": {}}}}}}}
    def source(*flags):
        Path("service.json").write_text(json.dumps(spec))
        ob("source", "add", doc, "api", "--from", "service.json", *flags)

    ob("init", doc)
    source("--pull")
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
    warning = "could not renew the stored credential for api; its renewal token was removed"

    def failed_renewal(**options):
        _, err = ob(*invoke, steps=fallback, code=3, **options)
        assert err.count(warning) == 1
        assert err.index(warning) < err.index("needs different context") < err.index("Sign in")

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
    flow = spec["components"]["securitySchemes"]["login"]["flows"]["authorizationCode"]
    flow["tokenUrl"] = issuer + "/other"
    source("--replace", "--keep-context")
    listed(False)
    assert all(s not in record() for s in renewals)
    state.accepted = "expired"
    ob(*invoke, "--no-input", code=3)
    state.saw("Bearer access-one")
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
    ob(*invoke, steps=[("for login? [y/N] ", "y"), ("): ", "public-client")], code=3)
    state.saw("authorize")
    listed(False)


if __name__ == "__main__":
    if sys.argv[1] == "limit-file-size":
        import resource
        import signal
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
            os.chdir(directory)
            exercise(sys.argv[1], stack)
