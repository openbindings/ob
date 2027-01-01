"""Positive and negative checks of check-archive-signature.py.

Each test makes its own temporary directory, generates throwaway Ed25519 keys
in it and signs only files it created there. ssh-keygen runs with an empty
home, no agent and every file named explicitly. Nothing uses the network.
Run it with python3 -I -B tools/test_archive_signature.py from the repository.
"""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

CHECKER = Path(__file__).resolve().with_name('check-archive-signature.py')
SSH_KEYGEN = shutil.which('ssh-keygen')
IDENTITY = 'rehearsal@ob.invalid'
NAMESPACE = 'ob-rehearsal-archive'
ARCHIVE = 'ob-0.0.0-rehearsal-x86_64-unknown-linux-gnu.tar.gz'
CARRIED = ('PATH', 'SYSTEMROOT', 'WINDIR')


def sha256(data):
    return hashlib.sha256(data).hexdigest()


@unittest.skipUnless(SSH_KEYGEN, 'ssh-keygen from OpenSSH 8.1 or later is not on PATH')
class ArchiveSignature(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix='ob-signature-test-')
        self.addCleanup(scratch.cleanup)
        self.dir = Path(scratch.name)
        home = self.dir / 'home'
        home.mkdir()
        self.env = {name: os.environ[name] for name in CARRIED if name in os.environ}
        self.env.update(HOME=str(home), USERPROFILE=str(home))
        self.signer = self.keygen('signer')
        self.other = self.keygen('other')
        self.archive = self.dir / ARCHIVE
        self.archive.write_bytes(b'rehearsal archive\n')
        self.manifest = self.dir / 'SHA256SUMS'
        self.signature = self.dir / 'SHA256SUMS.sig'
        self.allowed = self.dir / 'allowed_signers'
        self.sign_manifest(self.entry())
        self.allow(self.signer)
        self.fingerprint = self.fingerprint_of(self.signer)

    def ssh_keygen(self, *args):
        return subprocess.run([SSH_KEYGEN, *args], cwd=self.dir, env=self.env, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=30, check=True)

    def keygen(self, name):
        key = self.dir / 'keys' / name
        key.parent.mkdir(exist_ok=True)
        self.ssh_keygen('-q', '-t', 'ed25519', '-N', '', '-C', '', '-f', str(key))
        return key

    def public(self, key):
        return Path(f'{key}.pub').read_text().split()[:2]

    def fingerprint_of(self, key):
        """The fingerprint as ssh-keygen computes it, independently of the checker."""
        return self.ssh_keygen('-l', '-E', 'sha256', '-f', f'{key}.pub').stdout.split()[1]

    def entry(self, name=ARCHIVE, marker=' '):
        return f'{sha256(self.archive.read_bytes())} {marker}{name}\n'

    def sign_manifest(self, text, key=None, namespace=NAMESPACE):
        """Write the manifest and sign it, leaving SHA256SUMS.sig beside it."""
        self.manifest.write_bytes(text.encode())
        self.signature.unlink(missing_ok=True)
        self.ssh_keygen('-Y', 'sign', '-f', str(key or self.signer), '-n', namespace, str(self.manifest))

    def signer_line(self, key, principal=IDENTITY, option=f'namespaces="{NAMESPACE}"'):
        key_type, blob = self.public(key)
        return f'{principal} {option} {key_type} {blob}'

    def allow(self, key):
        self.allowed.write_bytes(f'{self.signer_line(key)}\n'.encode())

    def check(self, **options):
        given = {'manifest': self.manifest, 'signature': self.signature, 'allowed_signers': self.allowed,
                 'identity': IDENTITY, 'namespace': NAMESPACE, 'fingerprint': self.fingerprint, **options}
        argv = [sys.executable, '-I', '-B', str(CHECKER), str(self.archive)]
        for name, value in given.items():
            argv += ['--' + name.replace('_', '-'), str(value)]
        result = subprocess.run(argv, cwd=self.dir, env=self.env, stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=60)
        output = result.stdout + result.stderr
        for key in (self.signer, self.other):
            self.assertNotIn(self.public(key)[1], output)
            self.assertNotIn(self.fingerprint_of(key), output)
        self.assertNotIn('PRIVATE KEY', output)
        return result

    def assertPasses(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            f'signature: the pinned key for {IDENTITY} signed the manifest in namespace {NAMESPACE}',
            f'checksum: {ARCHIVE} matches its entry in the signed manifest',
            'provenance: not checked'])

    def assertRefused(self, result, status, phrase):
        self.assertEqual(result.returncode, status, result.stderr)
        self.assertEqual(result.stdout, '')
        self.assertIn(phrase, result.stderr)

    def test_pinned_signature_and_matching_archive_pass(self):
        self.assertPasses(self.check())

    def test_binary_marker_among_other_entries_passes(self):
        self.sign_manifest(f'{sha256(b"other")}  ob-other.zip\n' + self.entry(marker='*'))
        self.assertPasses(self.check())

    def test_changed_archive_fails(self):
        self.archive.write_bytes(b'substituted archive\n')
        self.assertRefused(self.check(), 1, 'does not match the manifest entry')

    def test_changed_manifest_fails(self):
        self.manifest.write_bytes(f'{sha256(b"substituted")}  {ARCHIVE}\n'.encode())
        self.assertRefused(self.check(), 1, 'did not verify the manifest signature')

    def test_signature_by_another_key_fails(self):
        self.sign_manifest(self.entry(), key=self.other)
        self.assertRefused(self.check(), 1, 'did not verify the manifest signature')

    def test_signature_in_another_namespace_fails(self):
        self.sign_manifest(self.entry(), namespace='file')
        self.assertRefused(self.check(), 1, 'did not verify the manifest signature')

    def test_replaced_signer_and_signature_fail_the_fingerprint_pin(self):
        self.sign_manifest(self.entry(), key=self.other)
        self.allow(self.other)
        self.assertRefused(self.check(), 1, 'does not have the pinned fingerprint')

    def test_another_identity_fails(self):
        self.assertRefused(self.check(identity='someone@ob.invalid'), 1, 'not the pinned identity')

    def test_another_namespace_fails(self):
        self.assertRefused(self.check(namespace='file'), 1, 'not the pinned namespace')

    def test_malformed_allowed_signers_are_refused(self):
        def line(**fields):
            return f'{self.signer_line(self.signer, **fields)}\n'
        good = line()
        key_type, blob = self.public(self.signer)
        cases = {
            'comment line': f'# rehearsal\n{good}',
            'blank line': f'{good}\n',
            'second signer': f'{good}{self.signer_line(self.other)}\n',
            'trailing comment': good.replace('\n', ' rehearsal\n'),
            'missing final LF': good.rstrip('\n'),
            'CRLF': good.replace('\n', '\r\n'),
            'tab': good.replace(' ', '\t', 1),
            'double space': good.replace(' ', '  ', 1),
            'leading space': f' {good}',
            'escape character': line(principal='rehearsal\x1b@ob.invalid'),
            'NUL byte': good.replace('\n', '\0\n'),
            'non-ASCII principal': line(principal='réhearsal@ob.invalid'),
            'wildcard principal': line(principal='*'),
            'principal list': line(principal=f'{IDENTITY},someone@ob.invalid'),
            'quoted principal': line(principal=f'"{IDENTITY}"'),
            'wildcard namespace': line(option='namespaces="ob-*"'),
            'namespace list': line(option=f'namespaces="{NAMESPACE},file"'),
            'unquoted namespace': line(option=f'namespaces={NAMESPACE}'),
            'certificate authority': line(option=f'cert-authority,namespaces="{NAMESPACE}"'),
            'validity option': line(option=f'namespaces="{NAMESPACE}",valid-before="20990101"'),
            'missing namespace option': f'{IDENTITY} {key_type} {blob}\n',
            'another key type': good.replace(key_type, 'ssh-rsa'),
            'truncated key': good.replace(blob, blob[:-4]),
            'padded key': good.replace(blob, f'{blob}='),
        }
        for case, text in cases.items():
            with self.subTest(case):
                self.allowed.write_bytes(text.encode())
                self.assertRefused(self.check(), 2, 'must be exactly one line')

    def test_key_that_is_not_ed25519_is_refused(self):
        key_type, blob = self.public(self.signer)
        self.allowed.write_bytes(f'{IDENTITY} namespaces="{NAMESPACE}" {key_type} B{blob[1:]}\n'.encode())
        self.assertRefused(self.check(), 2, 'not an Ed25519 public key')

    def test_unarmored_signature_fails(self):
        self.signature.write_bytes(b'not a signature\n')
        self.assertRefused(self.check(), 1, 'not an armored SSH signature')

    def test_missing_entry_fails(self):
        name = 'ob-0.0.0-rehearsal-aarch64-apple-darwin.tar.gz'
        self.assertRefused(self.check(name=name), 1, f'no entry for {name}')

    def test_duplicate_entry_is_refused(self):
        self.sign_manifest(self.entry() + self.entry())
        self.assertRefused(self.check(), 2, 'more than once')

    def test_path_entry_is_refused(self):
        self.sign_manifest(self.entry(name=f'../{ARCHIVE}'))
        self.assertRefused(self.check(), 2, 'manifest line 1')

    def test_crlf_manifest_is_refused(self):
        self.sign_manifest(self.entry().replace('\n', '\r\n'))
        self.assertRefused(self.check(), 2, 'LF line endings')

    def test_malformed_fingerprint_is_refused(self):
        self.assertRefused(self.check(fingerprint='MD5:00'), 2, 'not in the accepted form')

    def test_missing_ssh_keygen_is_refused(self):
        self.assertRefused(self.check(ssh_keygen=self.dir / 'absent' / 'ssh-keygen'), 2, 'cannot run')

    def test_relative_ssh_keygen_is_refused(self):
        self.assertRefused(self.check(ssh_keygen='ssh-keygen'), 2, 'not an absolute path')

    def test_program_without_verify_fails(self):
        # Python stands in for an ssh-keygen older than OpenSSH 8.1. Both reject -Y and exit nonzero.
        self.assertRefused(self.check(ssh_keygen=sys.executable), 1, 'did not verify the manifest signature')


if __name__ == '__main__':
    unittest.main()
