"""Package the crates that read, run and describe Usage tools: python3 -B tools/test_packages.py

Each must package from its manifest and carry its license, and ob-usage-reader the notices of
the module it embeds. This packages without compiling. No crate is published.
"""
from pathlib import Path
import subprocess
import tarfile
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]
CRATES = ['expose', 'runner', 'tool', 'usage-reader', 'usage']


class Packages(unittest.TestCase):
    def test_each_crate_packages_with_its_license_and_notices(self):
        rust = tomllib.loads((ROOT / 'rust-toolchain.toml').read_text(encoding='utf-8'))['toolchain']['channel']
        for crate in CRATES:
            with self.subTest(crate), tempfile.TemporaryDirectory() as target:
                source = ROOT / 'crates' / crate
                result = subprocess.run(
                    ['cargo', 'package', '--locked', '--offline', '--no-verify', '--allow-dirty', '--exclude-lockfile',
                     '--target-dir', target, '--manifest-path', source / 'Cargo.toml'],
                    cwd=ROOT, capture_output=True, encoding='utf-8')
                self.assertEqual(result.returncode, 0, result.stderr)
                with tarfile.open(next(Path(target, 'package').glob('*.crate'))) as archive:
                    files = {name.split('/', 1)[1]: archive.extractfile(name).read() for name in archive.getnames()}
                self.assertEqual(files.get('LICENSE'), (ROOT / 'LICENSE').read_bytes())
                if crate == 'usage-reader':
                    self.assertIn(b'usage-lib 7.7.0', files.get('THIRD-PARTY-NOTICES.txt', b''))
                    self.assertIn(b'Rust Standard Library', files.get(f'rust-{rust}/COPYRIGHT-library.html', b''))


if __name__ == '__main__':
    unittest.main()
