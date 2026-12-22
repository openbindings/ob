"""Main-branch catalogue supplier (synthetic, local, stdlib only).

Usage: python3 -I catalogue_provider.py (search|availability) --holdings ABSOLUTE_JSONL

Reads one JSON request per stdin line and writes newline-delimited JSON values,
flushing each. The holdings file is rescanned for every request, so hits stream
as they are found and a damaged record ends the process (status 4) after any
earlier hits have been written.
"""
import json
import os
import sys

LIMIT_DEFAULT, LIMIT_MAX = 20, 100


class Damaged(Exception):
    pass


def emit(value):
    sys.stdout.write(json.dumps(value, separators=(",", ":"), sort_keys=True) + "\n")
    sys.stdout.flush()


def problem(n, text):
    return {"type": "problem", "request": n, "problem": text}


def records(path):
    with open(path, encoding="utf-8") as f:
        for lineno, line in enumerate(f, 1):
            if not line.strip():
                continue
            try:
                yield json.loads(line)
            except ValueError:
                raise Damaged(f"{path}:{lineno}: unreadable holdings record") from None


def search(n, req, path):
    if not isinstance(req, dict) or set(req) - {"query", "limit"}:
        return emit(problem(n, "expected an object with query and optional limit"))
    query, limit = req.get("query"), req.get("limit", LIMIT_DEFAULT)
    if not isinstance(query, str) or not query.strip():
        return emit(problem(n, "query must be a non-blank string"))
    if type(limit) is not int or not 1 <= limit <= LIMIT_MAX:
        return emit(problem(n, f"limit must be an integer from 1 to {LIMIT_MAX}"))
    terms = query.lower().split()
    count = 0
    for rec in records(path):
        if count == limit:
            break
        text = " ".join([rec["title"], rec["author"], *rec["subjects"]]).lower()
        if all(t in text for t in terms):
            count += 1
            emit({"type": "hit", "request": n, "id": rec["id"], "title": rec["title"],
                  "author": rec["author"], "year": rec["year"], "branch": rec["branch"]})
    emit({"type": "end", "request": n, "count": count})


def availability(n, req, path):
    if not isinstance(req, dict) or set(req) != {"id"} or not isinstance(req["id"], str) or not req["id"]:
        return emit(problem(n, "expected an object with a non-empty id"))
    for rec in records(path):
        if rec["id"] == req["id"]:
            return emit({"type": "availability", "request": n, "id": rec["id"], "copies": rec["copies"]})
    emit(problem(n, f"no holding {req['id']}"))


OPERATIONS = {"search": search, "availability": availability}


def main(argv):
    if "CATALOGUE_TOKEN" in os.environ:
        print("catalogue: refusing to run with CATALOGUE_TOKEN in the environment", file=sys.stderr)
        return 5
    if len(argv) != 3 or argv[0] not in OPERATIONS or argv[1] != "--holdings" or not os.path.isabs(argv[2]):
        print("usage: catalogue_provider.py (search|availability) --holdings ABSOLUTE_JSONL", file=sys.stderr)
        return 2
    handle, path = OPERATIONS[argv[0]], argv[2]
    n = 0
    try:
        for raw in iter(sys.stdin.buffer.readline, b""):
            if not raw.strip():
                continue
            n += 1
            try:
                req = json.loads(raw)
            except ValueError:
                emit(problem(n, "request is not a JSON text"))
                continue
            handle(n, req, path)
    except Damaged as exc:
        print(f"catalogue: {exc}", file=sys.stderr)
        return 4
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
