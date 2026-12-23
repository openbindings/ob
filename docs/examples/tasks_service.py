"""A small task service for trying ob, described by tasks.openapi.json. Python 3.9 or later.

It listens on 127.0.0.1:4010, keeps tasks in memory and stops with Ctrl+C.
GET /me accepts the made-up bearer token example-token.
"""
import json
from http.server import BaseHTTPRequestHandler, HTTPServer

tasks = [{"id": "t_1", "title": "Fix the gate"}]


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
        length = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(length))
        if self.path != "/tasks":
            return self.answer(404, {"error": "no such path"})
        task = {"id": f"t_{len(tasks) + 1}", "title": body["title"]}
        tasks.append(task)
        self.answer(201, task)


if __name__ == "__main__":
    server = HTTPServer(("127.0.0.1", 4010), Tasks)
    print("Task service on http://127.0.0.1:4010. Press Ctrl+C to stop.", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
