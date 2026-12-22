"""Union-catalogue supplier (synthetic, local, stdlib only): a second, independent
realization of catalogue.search with different data and ranking.

Usage: python3 -I union_catalogue.py search --union ABSOLUTE_JSON

Loads every branch once at start-up and answers each stdin request line with
its hits oldest first, then an end value.
"""
import json
import os
import sys

LIMIT_MAX = 100


def emit(value):
    sys.stdout.write(json.dumps(value, separators=(",", ":"), sort_keys=True) + "\n")
    sys.stdout.flush()


def load(path):
    with open(path, encoding="utf-8") as f:
        branches = json.load(f)["branches"]
    index = []
    for branch, items in branches.items():
        for rec in items:
            text = " ".join([rec["title"], rec["author"], *rec["subjects"]]).lower()
            index.append((rec["year"], rec["id"], text, dict(rec, branch=branch)))
    index.sort(key=lambda row: row[:2])
    return index


def answer(n, req, index):
    ok = isinstance(req, dict) and not set(req) - {"query", "limit"}
    query, limit = (req.get("query"), req.get("limit", 20)) if ok else (None, None)
    if not isinstance(query, str) or not query.strip() or type(limit) is not int or not 1 <= limit <= LIMIT_MAX:
        return emit({"type": "problem", "request": n, "problem": "invalid search request"})
    terms = query.lower().split()
    hits = [rec for _, _, text, rec in index if all(t in text for t in terms)][:limit]
    for rec in hits:
        emit({"type": "hit", "request": n, "id": rec["id"], "title": rec["title"],
              "author": rec["author"], "year": rec["year"], "branch": rec["branch"]})
    emit({"type": "end", "request": n, "count": len(hits)})


def main(argv):
    if "CATALOGUE_TOKEN" in os.environ:
        print("union: refusing to run with CATALOGUE_TOKEN in the environment", file=sys.stderr)
        return 5
    if len(argv) != 3 or argv[0] != "search" or argv[1] != "--union" or not os.path.isabs(argv[2]):
        print("usage: union_catalogue.py search --union ABSOLUTE_JSON", file=sys.stderr)
        return 2
    index = load(argv[2])
    n = 0
    for raw in iter(sys.stdin.buffer.readline, b""):
        if not raw.strip():
            continue
        n += 1
        try:
            req = json.loads(raw)
        except ValueError:
            emit({"type": "problem", "request": n, "problem": "request is not a JSON text"})
            continue
        answer(n, req, index)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
