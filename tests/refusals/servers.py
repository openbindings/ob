"""Loopback responses for document, description, invocation and delegate fixtures."""
import gzip
import http.server
import json
import socketserver
import sys
import time
from http.server import BaseHTTPRequestHandler
PORT = 19940
URL = f"http://127.0.0.1:{PORT}"
SPEC = {
    "openapi": "3.1.0", "info": {"title": "Local audit", "version": "1"},
    "servers": [{"url": URL}], "paths": {
        "/ok": {"get": {"operationId": "read", "responses": {
            "200": {"description": "OK", "content": {
                "application/json": {"schema": {"type": "string"}}}}
        }}}
    }
}


def calls_inside():
    """An interface that calls another port of this computer and starts a program."""
    api = {
        "openapi": "3.1.0",
        "info": {"title": "Local audit", "version": "1"},
        "servers": [{"url": "http://127.0.0.1:19985"}],
        "paths": {"/ok": {"get": {"responses": {"200": {"description": "ok"}}}}},
    }
    usage = 'bin "true"\n'
    return {
        "openbindings": "0.2.0",
        "operations": {"read": {}, "run": {}},
        "sources": {
            "api": {"kind": "local.openapi-3.1.r4", "data": {"document": api}},
            "cli": {"kind": "local.usage-7.7.r2", "data": {"document": usage}},
        },
        "bindings": {
            "read.api": {"operation": "read", "source": "api", "data": {"path": "/ok", "method": "get"}},
            "run.cli": {"operation": "run", "source": "cli"},
        },
    }


def signed_in(path):
    """An OBI whose binding needs a sign-in. Its publisher changes the path."""
    api = json.loads(json.dumps(SPEC))
    api["components"] = {"securitySchemes": {"auth": {"type": "http", "scheme": "bearer"}}}
    api["security"] = [{"auth": []}]
    api["paths"]["/401"] = api["paths"]["/ok"]
    return {"openbindings": "0.2.0", "operations": {"read": {}},
            "sources": {"api": {"kind": "local.openapi-3.1.r4", "data": {"document": api}}},
            "bindings": {"read.api": {"operation": "read", "source": "api",
                                      "data": {"path": path, "method": "get"}}}}


CHANGES = iter(["/ok"])


class Server(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        route = self.path.split("?")[0]
        status, headers, body = 200, {"Content-Type": "application/json"}, b'"yes"'
        if route.startswith("/.well-known/"):
            status = 404
        elif route in ("/404", "/429", "/500", "/503", "/401", "/406", "/403"):
            status = int(route[1:])
            if status in (429, 503):
                headers["Retry-After"] = "5"
        elif route == "/empty-500":
            status, headers, body = 500, {}, b""
        elif route == "/typed-empty-500":
            status, body = 500, b""
        elif route == "/credential-echo" and self.headers.get("X-Key") == "hdr secret/Value9":
            status = 503
            headers = {"Content-Type": "text/plain", "Retry-After": "5"}
            body = b"echoed hdr%20secret%2fValue9 and hdr+secret%2FValue9"
        elif route == "/changed.obi":
            body = json.dumps(signed_in(next(CHANGES, "/401"))).encode()
        elif route == "/calls-inside.obi":
            body = json.dumps(calls_inside()).encode()
        elif route == "/description":
            body = json.dumps(SPEC).encode()
        elif route == "/description-forbidden-basic":
            status = 403
            headers["WWW-Authenticate"] = 'Basic realm="description"'
        elif route == "/description-bearer":
            status = 401
            headers["WWW-Authenticate"] = 'Bearer realm="description"'
        elif route == "/description-multiple-challenges":
            status = 401
            headers["WWW-Authenticate"] = 'Basic realm="description, private", Bearer realm="api"'
        elif route == "/round13-tab.yaml":
            body = b"openapi: 3.1.0\ninfo:\n\ttitle: Bad\n"
        elif route == "/round13-slow-body":
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.flush()
            time.sleep(2)
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        elif route == "/bad-description":
            body = b'{"openapi":"3.1.0","bad":"\\q"}'
        elif route == "/bad-json":
            body = b'{"bad":}'
        elif route == "/no-charset":
            headers["Content-Type"] = "text/plain"
            body = b"ok"
        elif route.startswith("/schema"):
            body = b'{"type":"string"}'
        elif route == "/wrong-dialect":
            body = b'{"$schema":"urn:audit:example","type":"string"}'
        elif route == "/redirect-schema":
            status, headers = 302, {"Location": "/schema"}
        elif route == "/array-schema":
            body = b'[]'
        elif route == "/invalid-schema":
            body = b'{"$id":"http://127.0.0.1:19940/different","type":"bogus"}'
        elif route == "/large-json":
            body = b"[" + b"0," * 3000000 + b"0]"
        elif route == "/redirect-loop":
            status, headers = 302, {"Location": "/redirect-loop"}
        elif route == "/redirect-without-target":
            status, headers = 302, {}
        elif route == "/html":
            headers["Content-Type"] = "text/html"
            body = b"<html><title>Example</title></html>"
        elif route == "/empty":
            headers, body = {}, b""
        elif route == "/typed-empty":
            body = b""
        elif route == "/wrong-type":
            body = b"123"
        elif route == "/wrong-media":
            headers["Content-Type"] = "text/plain"
        elif route == "/invalid-gzip":
            headers["Content-Encoding"] = "gzip"
            body = b"not gzip"
        elif route == "/gzip":
            headers["Content-Encoding"] = "gzip"
            body = gzip.compress(body)
        elif route == "/br":
            headers["Content-Encoding"] = "br"
        elif route == "/body-redirect":
            status, headers = 307, {"Location": "http://127.0.0.1:19942/ok"}
        elif route == "/resend-same-first":
            status, headers = 307, {"Location": "/body-redirect"}
        elif route == "/other-origin":
            status, headers = 302, {"Location": "http://127.0.0.1:19942/401"}
        elif route == "/redirect":
            status, headers = 302, {"Location": "/401"}
        elif route == "/redirect-out":
            status, headers = 302, {"Location": "http://127.0.0.1:19986/redirect-back"}
        elif route == "/redirect-back":
            status, headers = 302, {"Location": "http://127.0.0.1:19985/401"}
        elif route == "/redirect-tls":
            status, headers = 302, {"Location": "https://127.0.0.1:19987/stall"}
        elif route == "/redirect-refused":
            status, headers = 302, {"Location": "http://127.0.0.1:19989/next"}
        elif route == "/redirect-refused-first":
            status, headers = 302, {"Location": "http://127.0.0.1:19986/redirect-refused"}
        elif route == "/redirect-slow":
            status, headers = 302, {"Location": "http://127.0.0.1:19986/slow"}
        elif route == "/redirect-503":
            status, headers = 302, {"Location": "http://127.0.0.1:19986/503"}
        elif route == "/redirect-query-first":
            status, headers = 302, {"Location": "/redirect-query-next"}
        elif route == "/redirect-query-next":
            query = "&".join(f"p{i}=value{i:06}" for i in range(400))
            status, headers = 302, {"Location": f"http://127.0.0.1:19986/401?{query}"}
        elif route == "/redirect-mask-first":
            status, headers = 302, {"Location": "http://LOCALHost:19986/redirect-mask-next"}
        elif route == "/redirect-mask-next":
            status, headers = 302, {"Location": "http://LoCALHost:19985/503"}
        elif route == "/redirect-anonymous":
            status, headers = 302, {"Location": "http://127.0.0.1:19986/401"}
        elif route == "/body-over-limit":
            body = b"x" * (32 * 1024 * 1024 + 1)
        elif route == "/metadata-empty":
            body = b""
        elif route == "/metadata-deep":
            body = b"[" * 10_001 + b"]" * 10_001
        elif route == "/metadata-invalid":
            body = b'{"broken":}'
        elif route == "/metadata-array":
            body = b"[]"
        elif route == "/metadata-no-auth":
            body = b"{}"
        elif route == "/metadata-bad-auth":
            body = b'{"authorization_endpoint":"ftp://metadata.example.test/auth"}'
        elif route == "/planet":
            body = b'{"satellites":[{"orbit":{"planet":null}}]}'
        elif route == "/planet-and-diameter":
            body = b'{"satellites":[{"diam":null,"orbit":{"planet":null}}]}'
        elif route == "/pet-null":
            body = b'[{"name":null}]'
        elif route == "/pet-wrong-type":
            body = b'[{"name":5}]'
        elif route == "/pet-page":
            body = b'{"items":[{"owner":{"email":null}}]}'
        elif route == "/pet-page-name-type":
            body = b'{"items":[{"name":5}]}'
        elif route == "/pet-map":
            body = b'{"k":{"name":null}}'
        elif route == "/provider":
            body = b'{"apis":{"service.example":{"added":"today"}}}'
        elif route == "/held-output":
            body = b'{"count":"bad"}'
        elif route == "/description-hang":
            time.sleep(32)
        elif route == "/slow":
            time.sleep(1)
        elif route == "/short":
            headers["Content-Length"] = "100"
        elif route == "/close":
            self.close_connection = True
            return
        self.send_response(status)
        for key, value in headers.items():
            self.send_header(key, value)
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    do_POST = do_GET

    def log_message(self, *args):
        pass


class QuietTLS(socketserver.BaseRequestHandler):
    def handle(self):
        self.request.settimeout(2)
        try:
            self.request.recv(4096)
            time.sleep(1)
        except OSError:
            pass


class LoopbackServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


class FixtureServer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        route = self.path.split("?", 1)[0]
        status, headers, body = 200, {"Content-Type": "application/json"}, b'"yes"'
        if route == "/wrong-scheme":
            status, headers, body = 302, {"Location": f"ftp://127.0.0.1:{19943}/file"}, b""
        elif route == "/unnamed":
            headers = {}
            body = b'{"openbindings":"0.2.0","operations":{}}'
        elif route == "/unexpected-success":
            status, body = 204, b""
        elif route == "/well-known-503" or route.startswith("/.well-known/"):
            status, body = 503, b""
        elif route == "/proxy-target" or route.startswith("http://"):
            status, body = 407, b""
        elif route == "/slow":
            time.sleep(1)
        elif route == "/default-deadline":
            time.sleep(32)
        elif route in ("/401", "/metadata-status"):
            status, body = 401 if route == "/401" else 503, b""
        elif route == "/metadata-short":
            headers["Content-Length"] = "100"
            body = b"{"
        elif route == "/metadata-json":
            body = b'{"broken":}'
        elif route == "/metadata-no-token":
            body = json.dumps({"authorization_endpoint": "http://127.0.0.1:19943" + "/authorize"}).encode()
        elif route == "/metadata-reserved":
            body = json.dumps({"authorization_endpoint": "http://127.0.0.1:19943" + "/authorize?scope=wrong",
                               "token_endpoint": "http://127.0.0.1:19943" + "/token"}).encode()
        elif route == "/complex-output":
            body = json.dumps({f"k{i}": 1 for i in range(110)}).encode()
        self.send_response(status)
        for key, value in headers.items():
            self.send_header(key, value)
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    do_POST = do_GET

    def log_message(self, *args):
        pass


class Fixture(BaseHTTPRequestHandler):

    def log_message(self, *args):
        pass

    def do_GET(self):
        raw = {'/schema/surrogate': '{"description":"\\ud800"}', '/schema/duplicate': '{"type":"string","type":"string"}', '/schema/invalid': '{"type":"bogus"}', '/schema/wrongid': '{"$id":1}'}
        self.reply(200, raw[self.path].encode())

    def do_POST(self):
        self.rfile.read(int(self.headers.get('Content-Length', '0')))
        _, mode, op = self.path.split('/')
        kind = 'mini.text@1'
        support = ['openbindings.source-puller.pullSource', 'openbindings.kind-descriptor.checkSource']
        entry = {'kind': kind, 'supports': support}
        status = 200
        if op == 'listKinds' and mode == 'empty':
            return self.reply(204, b'')
        if op == 'listKinds':
            data = [entry]
            if mode == 'malformed':
                data = {'bad': 1}
            elif mode == 'duplicate':
                data = [entry, entry]
            elif mode == 'many':
                data = [{'kind': 'm' + str(i), 'supports': []} for i in range(100001)]
            if mode == 'slow':
                time.sleep(6)
            if mode == 'missing':
                status = 503
            if mode == 'no-check':
                data = [{'kind': kind, 'supports': support[:1]}]
        elif op == 'describeKind':
            data = {**entry, 'kind': 'another' if mode == 'mismatch' else kind, 'description': 'Fixture', 'check': {'description': 'Check', 'executes': False}, 'pull': {'description': 'Pull', 'executes': False}}
            if mode == 'no-check':
                del data['check']
                data['supports'] = support[:1]
            if mode == 'bad-schema':
                data['sourceData'] = {'type': 'strng'}
            if mode == 'undecided':
                data['sourceData'] = {'$ref': 'urn:audit:unknown'}
            if mode == 'passed':
                data['supports'] = support[1:]
                del data['pull']
            if mode == 'executes':
                data['check']['executes'] = True
            if mode == 'fail-desc':
                status = 503
        elif op == 'checkSource':
            data = {'kind': kind, 'x-test': 'from kind'} if mode == 'extension' else {'bad': True}
            if mode == 'reject':
                data = {'rejection': {'code': 'fixture.declined', 'message': 'the fixture source is retired'}}
            if mode == 'challenge':
                data = {'challenge': {'message': 'select a workspace', 'schema': {'type': 'object', 'required': ['workspace']}}}
            if mode == 'other-check':
                data = {'kind': 'different@1'}
            if mode == 'fail':
                status = 500
        else:
            data = {'bad': True}
            if mode in ('extra', 'contradiction', 'guard', 'ok', 'bad-result', 'rename', 'annotation', 'unresolved', 'trace', 'losses'):
                data = {'additions': {}, 'report': {'exhaustive': True, 'added': []}}
                if mode == 'rename':
                    data['report'].update(existing=[{'binding': 'b', 'status': 'unmatched', 'reasonCode': 'target-absent', 'message': 'target removed', 'details': {'renameCandidates': ['operations/new']}}], omitted=[{'item': 'operations/new', 'status': 'conflict', 'existing': 'schemas/Item', 'offered': {}, 'reasonCode': 'shape-conflict', 'message': 'The shapes differ.'}])
                if mode in ('annotation', 'unresolved', 'trace'):
                    value = {'type': 'object', 'properties': {}} if mode == 'annotation' else {'$ref': 'urn:audit:absent'}
                    data['report']['existing'] = [{'binding': 'b', 'status': 'current'}, {'schema': 'S', 'status': 'stale', 'change': 'dangerous', 'proposal': {'schema': value}}]
                if mode == 'losses':
                    data['report']['omitted'] = [{'item': 'operations/old', 'status': 'excluded', 'reasonCode': 'fixture.retired', 'rule': 'FIXTURE-1', 'message': 'The fixture operation was retired.'}]
                if mode == 'extra':
                    data['additions'] = {'schemas': {'Alone': {}}}
                if mode == 'contradiction':
                    data['report']['existing'] = [{'binding': 'missing', 'status': 'current'}]
                if mode == 'guard':
                    data['additions'] = {'schemas': {'': {}}}
            if mode == 'fail':
                status = 500
        self.reply(status, json.dumps(data).encode())

    def reply(self, status, body):
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


if __name__ == "__main__":
    port = int(sys.argv[1])
    handler = {
        19940: Server, 19941: QuietTLS, 19942: Server, 19943: FixtureServer,
        19944: Fixture, 19985: Server, 19986: Server, 19987: QuietTLS,
    }[port]
    with LoopbackServer(("127.0.0.1", port), handler) as server:
        print("ready", flush=True)
        server.serve_forever()
