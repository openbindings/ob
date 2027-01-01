"""Rehearse signing and checking a release with keys made for this run.

It stages small dummy archives for all six targets, then runs the collect,
sign and verify commands of tools/release.py as the release workflow does. The
good release has to pass, and each damaged one has to be refused for its own
reason. Everything, the keys included, lives in one temporary directory that is
removed at the end. It uses no real key, account or network service. It needs
ssh-keygen from OpenSSH 8.1 or later, and exits 1 if any case goes wrong.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import distribution as d
import release as r

VERSION, OLDER, NEWER = '9.9.9-rehearsal.2', '9.9.9-rehearsal.1', '9.9.9-rehearsal.3'
COMMIT, OTHER = '0123456789abcdef0123456789abcdef01234567', 'f' * 40
IDENTITY, NAMESPACE = 'rehearsal@ob.invalid', 'ob-rehearsal-archive'
VARIABLE = 'OB_REHEARSAL_SIGNING_KEY'
TOOL = Path(r.__file__).resolve()
REQUIRED, OPTIONAL = 'x86_64-unknown-linux-gnu', 'x86_64-apple-darwin'


def stages(root, version, commit=COMMIT, targets=tuple(d.TARGETS)):
    """What the build job uploads for each target, around a dummy program."""
    for target in targets:
        program = root.parent / f'{root.name}-{target}.bin'
        program.write_text(f'dummy ob {version} for {target}\n', encoding='utf-8')
        d.stage(program, version, target, d.ROOT, root / f'target-{target}', d.DEFAULT_EPOCH, {
            'target': target, 'version': version, 'build': {'mode': 'native'},
            'source': {'repository': 'rehearsal', 'commit': commit}, 'licenses': {'included': ['LICENSE']}})
    return root


class Rehearsal:
    def __init__(self, work):
        self.work = work
        self.results = []
        self.home = work / 'home'
        self.home.mkdir()
        self.key, self.signers, self.fingerprint = self.make_key('signer')
        self.other_key, self.other_signers, _ = self.make_key('other')

    def ssh_keygen(self, *args):
        return subprocess.run(['ssh-keygen', *args], env={'PATH': os.environ['PATH'], 'HOME': str(self.home)},
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, check=True).stdout

    def make_key(self, name):
        """A private key's text, held in memory only, its signers file and its
        fingerprint."""
        path = self.work / name
        self.ssh_keygen('-q', '-t', 'ed25519', '-N', '', '-C', '', '-f', str(path))
        private = path.read_text(encoding='ascii')
        path.unlink()
        public = ' '.join(Path(f'{path}.pub').read_text(encoding='ascii').split()[:2])
        signers = self.work / f'{name}.signers'
        signers.write_text(f'{IDENTITY} namespaces="{NAMESPACE}" {public}\n', encoding='ascii', newline='\n')
        return private, signers, self.ssh_keygen('-l', '-E', 'sha256', '-f', f'{path}.pub').split()[1]

    def tool(self, *args, key=None):
        env = {name: value for name, value in os.environ.items() if name != VARIABLE}
        if key is not None:
            env[VARIABLE] = key
        return subprocess.run([sys.executable, '-B', str(TOOL), *map(str, args)], env=env, capture_output=True,
                              text=True, timeout=120)

    def collect(self, incoming, version=VERSION, commit=COMMIT):
        out = self.work / f'dist-{incoming.name}'
        return out, self.tool('collect', '--from', incoming, '--version', version, '--commit', commit, '--out', out)

    def sign(self, dist, key, namespace=NAMESPACE):
        (dist / r.SIGNATURE).unlink(missing_ok=True)
        return self.tool('sign', '--dist', dist, '--key-variable', VARIABLE, '--namespace', namespace, key=key)

    def verify(self, dist, version=VERSION, signers=None):
        return self.tool('verify', '--dist', dist, '--version', version, '--commit', COMMIT,
                         '--signers', signers or self.signers, '--fingerprint', self.fingerprint, '--identity', IDENTITY, '--namespace', NAMESPACE)

    def record(self, name, result, refusal=None):
        """The case holds if the tool accepted, or refused with the text refusal."""
        said = (result.stderr or result.stdout).strip()
        held = result.returncode == 0 if refusal is None else result.returncode == 1 and refusal in said
        self.results.append(held)
        print(f'{"ok  " if held else "FAIL"} {name}: exit {result.returncode}, {said.replace(str(self.work), "WORK")}')

    def released(self, version):
        """A good signed release, which every damaged case starts from."""
        dist, collected = self.collect(stages(self.work / f'targets-{version}', version), version)
        self.record(f'collect six archives of {version}', collected)
        self.record(f'sign {version}', self.sign(dist, self.key))
        return dist

    def copy(self, dist, name):
        return Path(shutil.copytree(dist, self.work / name))

    def run(self):
        good = self.released(VERSION)
        self.record('verify the good release', self.verify(good))
        archive = d.archive_name(VERSION, REQUIRED)

        def altered(case):
            dist = self.copy(good, case)
            data = bytearray((dist / archive).read_bytes())
            data[len(data) // 2] ^= 1
            (dist / archive).write_bytes(data)
            return dist

        self.record('altered archive', self.verify(altered('altered')), 'does not match the manifest entry')
        dist = altered('altered-sums')
        d.write_sums(dist, d.read_sums(dist / r.SUMS))
        self.record('altered archive with new checksums', self.verify(dist), 'did not verify the manifest signature')
        dist = self.copy(good, 'other-key')
        self.sign(dist, self.other_key)
        self.record('signed with the wrong key', self.verify(dist), 'did not verify the manifest signature')
        self.record('wrong key and its own signers file', self.verify(dist, signers=self.other_signers),
                    'does not have the pinned fingerprint')
        dist = self.copy(good, 'other-purpose')
        self.sign(dist, self.key, 'another-purpose')
        self.record('right key, signed for another purpose', self.verify(dist), 'did not verify the manifest signature')
        for case, name in (('missing archive', archive), ('missing signature', r.SIGNATURE),
                           ('missing provenance', r.provenance_name(VERSION))):
            dist = self.copy(good, case.replace(' ', '-'))
            (dist / name).unlink()
            self.record(case, self.verify(dist), f'missing or unexpected files: {name}')
        dist = self.copy(good, 'missing-sums')
        (dist / r.SUMS).unlink()
        self.record('missing checksums', self.verify(dist), 'No such file')
        dist = self.copy(good, 'extra')
        (dist / 'extra.txt').write_text('not listed\n', encoding='utf-8')
        self.record('a file nobody signed', self.verify(dist), 'missing or unexpected files: extra.txt')
        self.record('wrong version asked for', self.verify(good, NEWER), f'SHA256SUMS lists no ob-{NEWER}')

        older = self.released(OLDER)
        dist = self.copy(older, 'older-renamed')
        for name in (path.name for path in list(dist.iterdir()) if OLDER in path.name):
            (dist / name).rename(dist / name.replace(OLDER, VERSION))
        self.record('an older signed release under new file names', self.verify(dist),
                    f'SHA256SUMS lists no ob-{VERSION}')

        dist, _ = self.collect(stages(self.work / 'other-commit', VERSION, commit=OTHER), commit=OTHER)
        self.sign(dist, self.key)
        self.record('a signed release of another commit', self.verify(dist), f'names commit {OTHER}')

        dist = self.copy(good, 'no-key')
        self.record('no signing key', self.sign(dist, None), 'holds no signing key')
        self.record('a damaged signing key', self.sign(dist, self.key.replace('OPENSSH', 'BROKEN')), 'did not sign')

        _, result = self.collect(stages(self.work / 'required-missing', VERSION,
                                        targets=[t for t in d.TARGETS if t != REQUIRED]))
        self.record('a required system missing', result, f'no archive for the required {REQUIRED}')
        dist, result = self.collect(stages(self.work / 'optional-missing', VERSION,
                                           targets=[t for t in d.TARGETS if t != OPTIONAL]))
        self.record('an optional system missing is accepted', result)
        self.sign(dist, self.key)
        self.record('and verifies', self.verify(dist))
        incoming = stages(self.work / 'mixed', VERSION, targets=[t for t in d.TARGETS if t != REQUIRED])
        stages(incoming, VERSION, commit=OTHER, targets=[REQUIRED])
        self.record('one archive built from another commit', self.collect(incoming)[1], 'records commit')
        self.record('archives of another version', self.collect(stages(self.work / 'old', OLDER))[1], 'not the files of')
        return all(self.results)


def main():
    if not shutil.which('ssh-keygen'):
        print('ssh-keygen is not on PATH. Install OpenSSH 8.1 or later', file=sys.stderr)
        return 1
    with tempfile.TemporaryDirectory(prefix='ob-signing-rehearsal-') as scratch:
        work = Path(scratch).resolve()
        rehearsal = Rehearsal(work)
        passed = rehearsal.run()
        text = [path for path in work.rglob('*') if path.is_file() and b'PRIVATE KEY' in path.read_bytes()]
    left = bool(text) or work.exists()
    print(json.dumps({'cases': len(rehearsal.results), 'as expected': sum(rehearsal.results),
                      'private key left on disk': left}))
    return 0 if passed and not left else 1


if __name__ == '__main__':
    sys.exit(main())
