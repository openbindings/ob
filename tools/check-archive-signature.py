"""Check a detached SSH signature over a checksum manifest, then an archive against it.

docs/releasing-archives.md describes its use. A pass shows that ssh-keygen
accepted the manifest signature for the one pinned Ed25519 key, identity and
namespace, and that the archive matches its entry in that manifest. It does
not check provenance or show that ssh-keygen is genuine. ssh-keygen gets every
file by name, an allowed signers file rebuilt from the checked entry and no
SSH agent socket. The check prints no key or fingerprint and opens no network
connection.
"""
import argparse
import base64
import hashlib
import hmac
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile

MANIFEST_LIMIT = 1024 * 1024
FILE_LIMIT = 64 * 1024
TIMEOUT = 30
NAME = re.compile(r'[A-Za-z0-9_+-][A-Za-z0-9._+-]*')
ENTRY = re.compile(r'([0-9a-f]{64}) [ *](.*)')
IDENTITY = re.compile(r'[A-Za-z0-9_][A-Za-z0-9._@+-]*')
NAMESPACE = re.compile(r'[A-Za-z0-9_][A-Za-z0-9._@-]*')
FINGERPRINT = re.compile(r'SHA256:[A-Za-z0-9+/]{43}')
KEY_TYPE = 'ssh-ed25519'
KEY_PREFIX = struct.pack('>I', len(KEY_TYPE)) + KEY_TYPE.encode() + struct.pack('>I', 32)
# The only allowed signers file accepted, matched as bytes so that any other
# byte fails. An Ed25519 key blob is 51 bytes, which is 68 base64 characters.
SIGNER = re.compile(
    f'({IDENTITY.pattern}) namespaces="({NAMESPACE.pattern})" {KEY_TYPE} ([A-Za-z0-9+/]{{68}})\n'.encode())
SIGNATURE_ARMOR = b'-----BEGIN SSH SIGNATURE-----'
# What a child process needs to start, on Windows in particular. Nothing else
# from the caller's environment reaches ssh-keygen.
CARRIED = ('PATH', 'SYSTEMROOT', 'WINDIR')


class Failed(Exception):
    """The check ran and did not pass (exit 1)."""


class Unusable(Exception):
    """An input, the pin or ssh-keygen cannot be used as given (exit 2)."""


def read_bounded(path, limit, what):
    try:
        with open(path, 'rb') as source:
            data = source.read(limit + 1)
    except OSError as e:
        raise Unusable(f'cannot read the {what} {path}: {e.strerror or e}') from None
    if len(data) > limit:
        raise Unusable(f'the {what} {path} is larger than {limit} bytes')
    return data


def write_private(path, data):
    """Create path for its owner only and write data to it."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, 'O_NOFOLLOW', 0) | getattr(os, 'O_BINARY', 0)
    with open(os.open(path, flags, 0o600), 'wb') as target:
        target.write(data)


def fingerprint(blob):
    return 'SHA256:' + base64.b64encode(hashlib.sha256(blob).digest()).decode().rstrip('=')


def check_pin(allowed, identity, namespace, pinned):
    """Hold the allowed signers file to one canonical Ed25519 line for the pin and return its key."""
    entry = SIGNER.fullmatch(allowed)
    if not entry:
        raise Unusable('the allowed signers file must be exactly one line '
                       'IDENTITY namespaces="NAMESPACE" ssh-ed25519 KEY ending in LF')
    blob = base64.b64decode(entry[3], validate=True)
    if not blob.startswith(KEY_PREFIX):
        raise Unusable('the allowed signers key is not an Ed25519 public key')
    if entry[1].decode() != identity:
        raise Failed('the allowed signer is not the pinned identity')
    if entry[2].decode() != namespace:
        raise Failed("the allowed signer's namespace is not the pinned namespace")
    if not hmac.compare_digest(fingerprint(blob), pinned):
        raise Failed('the allowed signer key does not have the pinned fingerprint')
    return blob


def verify_signature(ssh_keygen, blob, signature, manifest, identity, namespace):
    """Run ssh-keygen -Y verify over the bytes already read, from an empty home."""
    # mkdtemp makes the directory for its owner only.
    with tempfile.TemporaryDirectory(prefix='ob-signature-check-') as scratch:
        signers = Path(scratch) / 'allowed_signers'
        sig = Path(scratch) / 'manifest.sig'
        # Rebuilt from the checked key and the pins. The given file is not read again.
        key = base64.b64encode(blob).decode()
        write_private(signers, f'{identity} namespaces="{namespace}" {KEY_TYPE} {key}\n'.encode())
        write_private(sig, signature)
        env = {name: os.environ[name] for name in CARRIED if name in os.environ}
        env.update(HOME=scratch, USERPROFILE=scratch)
        try:
            # Its output names the key, so it stays unprinted.
            result = subprocess.run(
                [ssh_keygen, '-Y', 'verify', '-f', str(signers), '-I', identity, '-n', namespace,
                 '-s', str(sig)],
                input=manifest, capture_output=True, cwd=scratch, env=env, timeout=TIMEOUT)
        except OSError as e:
            raise Unusable(f'cannot run {ssh_keygen}: {e.strerror or e}') from None
        except subprocess.TimeoutExpired:
            raise Unusable(f'{ssh_keygen} did not finish within {TIMEOUT} seconds') from None
    # Any nonzero status counts, including from an ssh-keygen too old for -Y verify.
    if result.returncode != 0:
        raise Failed('ssh-keygen did not verify the manifest signature for the pinned signer and namespace')


def manifest_digest(manifest, name):
    """The SHA-256 the signed manifest gives for name, in sha256sum format."""
    try:
        text = manifest.decode('ascii')
    except UnicodeDecodeError:
        raise Unusable('the manifest is not ASCII text') from None
    if '\r' in text or not text.endswith('\n'):
        raise Unusable('the manifest must use LF line endings and end with a newline')
    digests = {}
    for number, line in enumerate(text.split('\n')[:-1], 1):
        match = ENTRY.fullmatch(line)
        if not match or not NAME.fullmatch(match[2]):
            raise Unusable(f'manifest line {number} does not read "SHA256  ARCHIVE-NAME"')
        if match[2] in digests:
            raise Unusable(f'the manifest names {match[2]} more than once')
        digests[match[2]] = match[1]
    if name not in digests:
        raise Failed(f'the signed manifest has no entry for {name}')
    return digests[name]


def file_digest(path):
    digest = hashlib.sha256()
    try:
        with open(path, 'rb') as source:
            for block in iter(lambda: source.read(1024 * 1024), b''):
                digest.update(block)
    except OSError as e:
        raise Unusable(f'cannot read the archive {path}: {e.strerror or e}') from None
    return digest.hexdigest()


def check(args):
    for value, pattern, what in ((args.identity, IDENTITY, 'identity'),
                                 (args.namespace, NAMESPACE, 'namespace'),
                                 (args.fingerprint, FINGERPRINT, 'fingerprint')):
        if not pattern.fullmatch(value):
            raise Unusable(f'the pinned {what} {value!r} is not in the accepted form')
    name = args.name or args.artifact.name
    if not NAME.fullmatch(name):
        raise Unusable(f'{name!r} is not a plain archive file name')
    ssh_keygen = str(args.ssh_keygen or shutil.which('ssh-keygen') or '')
    if not ssh_keygen:
        raise Unusable('ssh-keygen is not on PATH. Install OpenSSH 8.1 or later or give --ssh-keygen')
    # A relative path could resolve to a program in the current directory.
    if not os.path.isabs(ssh_keygen):
        raise Unusable(f'{ssh_keygen} is not an absolute path. Give --ssh-keygen with an absolute path')
    allowed = read_bounded(args.allowed_signers, FILE_LIMIT, 'allowed signers file')
    signature = read_bounded(args.signature, FILE_LIMIT, 'signature')
    manifest = read_bounded(args.manifest, MANIFEST_LIMIT, 'manifest')
    blob = check_pin(allowed, args.identity, args.namespace, args.fingerprint)
    if not signature.startswith(SIGNATURE_ARMOR):
        raise Failed(f'{args.signature} is not an armored SSH signature')
    verify_signature(ssh_keygen, blob, signature, manifest, args.identity, args.namespace)
    expected = manifest_digest(manifest, name)
    if not hmac.compare_digest(file_digest(args.artifact), expected):
        raise Failed(f'{args.artifact} does not match the manifest entry for {name}')
    print(f'signature: the pinned key for {args.identity} signed the manifest in namespace {args.namespace}')
    print(f'checksum: {name} matches its entry in the signed manifest')
    print('provenance: not checked')


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('artifact', type=Path, help='the archive to check')
    parser.add_argument('--manifest', type=Path, required=True, help='SHA-256 manifest in sha256sum format')
    parser.add_argument('--signature', type=Path, required=True, help='detached SSH signature over the manifest')
    parser.add_argument('--allowed-signers', type=Path, required=True, help='file holding the one pinned signer')
    parser.add_argument('--identity', required=True, help='pinned signer identity')
    parser.add_argument('--namespace', required=True, help='pinned signature namespace')
    parser.add_argument('--fingerprint', required=True, help='pinned SHA256 fingerprint of the signer key')
    parser.add_argument('--name', help='manifest entry to compare (default: the archive file name)')
    parser.add_argument('--ssh-keygen', type=Path,
                        help='absolute path of the ssh-keygen to run (default: the one on PATH)')
    args = parser.parse_args()
    try:
        check(args)
    except Failed as e:
        print(f'check-archive-signature: FAIL: {e}', file=sys.stderr)
        return 1
    except Unusable as e:
        print(f'check-archive-signature: error: {e}', file=sys.stderr)
        return 2
    return 0


if __name__ == '__main__':
    sys.exit(main())
