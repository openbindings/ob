"""Index production refusal calls without parsing Rust or depending on line numbers."""
import re
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# Mask data before scanning so comments, input examples and format strings cannot
# register a call. Preserve offsets for reporting the line that needs review.
TOKENS = re.compile(r'(?:br|r)(?P<hash>\#*)".*?"(?P=hash)|"(?:\\.|[^"\\])*"|'
                    r"'(?:\\.|[^'\\\n])'|//[^\n]*|/\*.*?\*/", re.S)
CALL = re.compile(r'\b(?:Error|Problem|InvocationError|Failure|WriteError|RequestError|'
                  r'HopError|Unfit|Unasked|Skip|Warning|DescriptionError|BindingCheck)'
                  r'::(?:[a-zA-Z_]\w*)\s*\(|\b(?:Err|refused|unreadable|'
                  r'syntax_hint|usage_error|trouble|cancelled|unusable|unasked|'
                  r'unconfirmed|not_found|no_verdict)\s*\(|'
                  r'\bSelf::(?:new|usage|refuse|refused|trouble|diagnostic)\s*\(|'
                  r'\b(?:Error|Problem|Unfit|Warning)(?=\s*\{)')
ITEMS = re.compile(r'\bfn\s+(\w+)\s*(?:<[^\n]*?>\s*)?\(|'
                   r'#\s*\[\s*(?:test|(?:tokio::)?test\([^]]*\)|cfg\(\s*(?:test\s*|all\(\s*(?:test\b[^]]*|unix,\s*test\s*\)))\))\s*\]|[{};]|' + CALL.pattern)


def calls(source):
    masked = TOKENS.sub(lambda m: re.sub(r'[^\n]', ' ', m[0]), source)
    scope = []
    pending = None
    for m in ITEMS.finditer(masked):
        token = m[0]
        if m[1]:
            if pending != '<test>':
                pending = m[1]
        elif token.startswith('#'):
            pending = '<test>'
        elif token == '{':
            scope.append(pending)
            pending = None
        elif token == '}':
            if scope:
                scope.pop()
        elif token == ';':
            pending = None
        elif '<test>' not in scope and pending != '<test>':
            if token in {'Error', 'Problem', 'Unfit', 'Warning'}:
                # A type in an item signature is not a struct literal.
                if re.search(r'(?:\b(?:impl|struct|enum|for)|->)\s*$', masked[:m.start()]):
                    continue
                token += ' {}'
            fn = next((name for name in reversed(scope) if name), '<module>')
            yield fn, token.rstrip(' (\n\t'), source.count('\n', 0, m.start()) + 1


def census():
    result = {}
    for path in sorted((ROOT / 'src').rglob('*.rs')):
        if path.name == 'tests.rs' or 'tests' in path.parts:
            continue
        for fn, call, line in calls(path.read_text()):
            anchor = f'{path.relative_to(ROOT)}::{fn}'
            result.setdefault(anchor, Counter())[call] += 1
    return result


def verify(ledger, catalog):
    actual = census()
    differences = []
    for anchor in sorted(actual.keys() | ledger.keys()):
        record = ledger.get(anchor, {})
        expected = Counter(record.get('calls', {}))
        observed = actual.get(anchor, Counter())
        if expected != observed:
            differences.append(f'{anchor}: added {dict(observed-expected)}, removed {dict(expected-observed)}')
        if (not record.get('rows') and not record.get('reason') or
                any(key not in catalog for key in record.get('rows', []))):
            differences.append(f'{anchor}: register a catalog row or explain the handoff')
    if differences:
        raise AssertionError('\n'.join(differences))

def proof_digest(anchors):
    """Changing any function used by a reachability argument calls for reviewing it."""
    import hashlib
    digest = hashlib.sha256()
    # The pinned SDK and release target matrix are assumptions in several proofs.
    lock = (ROOT / 'Cargo.lock').read_text()
    sdk = sorted(set(re.findall(r'git\+https://github.com/openbindings/[^"\n]+', lock)))
    workflow = (ROOT / '.github/workflows/ci.yml').read_text()
    hosts = re.search(r'^\s*os: \[(.+)\]', workflow, re.M)
    digest.update(('\n'.join(sdk) + '\n' + hosts[1]).encode())
    for anchor in sorted(anchors):
        path, name = anchor.rsplit('::', 1)
        source = (ROOT / path).read_text()
        masked = TOKENS.sub(lambda m: ' ' * len(m[0]), source)
        matches = list(re.finditer(r'\bfn\s+' + re.escape(name) + r'\b', masked))
        if not matches:
            raise AssertionError(f'invariant refers to absent function {anchor}')
        for match in matches:
            start = masked.find('{', match.end())
            level = 0
            for brace in re.finditer('[{}]', masked[start:]):
                level += 1 if brace[0] == '{' else -1
                if level == 0:
                    digest.update(source[match.start():start + brace.end()].encode())
                    break
    return digest.hexdigest()[:16]
