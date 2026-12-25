"""A small task service for trying ob, described by tasks.openapi.json. Python 3.9 or later.

It listens on this computer alone, at the port that tasks.openapi.json beside it names,
keeps tasks in memory and stops with Ctrl+C.
GET /me accepts the made-up bearer token example-token.
"""
import errno
import json
import os
import socket
import sys
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from socketserver import TCPServer
from urllib.parse import urlsplit

tasks = [{"id": "t_1", "title": "Fix the gate"}]
created = 1


class Tasks(BaseHTTPRequestHandler):
    def answer(self, status, value):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        if status == 401:
            self.send_header("WWW-Authenticate", "Bearer")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/tasks":
            self.answer(200, tasks)
        elif self.path == "/me":
            if self.headers.get("Authorization") == "Bearer example-token":
                self.answer(200, {"name": "Sam"})
            else:
                self.answer(401, {"error": "sign in"})
        else:
            for task in tasks:
                if self.path == "/tasks/" + task["id"]:
                    return self.answer(200, task)
            self.answer(404, {"error": "no such task"})

    def do_POST(self):
        global created
        text = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path != "/tasks":
            return self.answer(404, {"error": "no such path"})
        try:
            title = json.loads(text)["title"]
        except (ValueError, KeyError, TypeError):
            title = None
        if not isinstance(title, str):
            return self.answer(400, {"error": "send a JSON object with a title"})
        created += 1
        task = {"id": f"t_{created}", "title": title}
        tasks.append(task)
        self.answer(201, task)

    def do_DELETE(self):
        for task in tasks:
            if self.path == "/tasks/" + task["id"]:
                tasks.remove(task)
                self.send_response(204)
                return self.end_headers()
        self.answer(404, {"error": "no such task"})


class Server(TCPServer):  # HTTPServer would first look up this computer's name, which can take a minute.
    # On Windows this setting would let two programs have the same port.
    allow_reuse_address = os.name != "nt"


def answers(port):
    """Whether a program listens there already. macOS lets this one start beside a program that
    listens at the port on every address, and would then hand it that program's local calls."""
    with socket.socket() as probe:
        probe.settimeout(1)
        return probe.connect_ex(("127.0.0.1", port)) == 0


if __name__ == "__main__":
    description = json.loads(Path(__file__).with_name("tasks.openapi.json").read_text(encoding="utf-8"))
    port = urlsplit(description["servers"][0]["url"]).port or 80
    try:
        if answers(port):
            raise OSError(errno.EADDRINUSE, "in use")
        server = Server(("127.0.0.1", port), Tasks)
    except OSError as error:
        if error.errno == errno.EACCES:
            sys.exit(
                f"This computer does not let the service use port {port}. In tasks.openapi.json, "
                "name another one, as in http://127.0.0.1:4011, and start this again."
            )
        if error.errno != errno.EADDRINUSE:
            raise
        sys.exit(
            f"Port {port} is in use by another program. Leave that program running. In tasks.openapi.json, "
            f"change {port} to another number, such as {port + 1}, and start this again."
        )
    print(f"Task service on http://127.0.0.1:{port}. Press Ctrl+C to stop.", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
