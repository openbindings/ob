"""Test attribution.py on synthetic packages: python3 -B tools/test_attribution.py"""
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import attribution

COMMIT = 'a' * 40
TEXT = b'Permission is hereby granted,\r\nfree of charge\r\n'


class Attribution(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.dir = Path(temporary.name).resolve()

    def package(self, name, files=(), source='registry+https://example.test/index'):
        root = self.dir / name
        root.mkdir(parents=True)
        (root / '.cargo_vcs_info.json').write_text(json.dumps({'git': {'sha1': COMMIT}}), encoding='utf-8')
        for file in files:
            (root / file).parent.mkdir(parents=True, exist_ok=True)
            (root / file).write_bytes(files[file] if isinstance(files, dict) else TEXT)
        return {'id': name, 'name': name, 'version': '1.0.0', 'license': 'MIT', 'repository': None,
                'source': source, 'manifest_path': str(root / 'Cargo.toml')}

    def stored(self, name, commit=COMMIT, version='1.0.0'):
        digest = hashlib.sha256(TEXT).hexdigest()
        (self.dir / f'{digest}.txt').write_bytes(TEXT)
        (self.dir / 'index.json').write_text(json.dumps({'notices': [{
            'name': name, 'version': version, 'path': 'upstream/LICENSE', 'sha256': digest,
            'retrieved_from': f'https://raw.githubusercontent.com/o/r/{commit}/LICENSE'}]}), encoding='utf-8')
        return attribution.supplements(self.dir)

    def paths(self, package, stored=None):
        return [path for path, _, _ in attribution.notices_of(package, stored or {})]

    def test_every_gap_is_an_error(self):
        packages = [self.package('bare', ['README.md']), self.package('empty'), self.package('fine', ['LICENSE'])]
        with self.assertRaises(ValueError) as caught:
            attribution.generate(packages, {})
        self.assertIn('no license terms for bare 1.0.0', str(caught.exception))
        self.assertIn('no license terms for empty 1.0.0', str(caught.exception))
        self.assertNotIn('fine', str(caught.exception))

    def test_a_stored_text_covers_its_exact_version(self):
        package = self.package('bare')
        self.assertEqual(self.paths(package, self.stored('bare')), ['upstream/LICENSE'])
        with self.assertRaisesRegex(ValueError, 'no license terms'):
            self.paths(package, self.stored('bare', version='1.0.1'))

    def test_a_stored_text_must_come_from_the_recorded_commit(self):
        with self.assertRaisesRegex(ValueError, 'recorded commit'):
            self.paths(self.package('bare'), self.stored('bare', commit='b' * 40))

    def test_a_changed_stored_text_is_refused(self):
        self.stored('bare')
        next(self.dir.glob('*.txt')).write_bytes(b'changed')
        with self.assertRaisesRegex(ValueError, 'does not match its SHA-256'):
            attribution.supplements(self.dir)

    def test_packaged_notices_are_found_at_any_depth(self):
        files = ['AUTHORS', 'LICENSE-MIT', 'THIRD_PARTY', 'src/authors.rs', 'src/lib.rs', 'vendor/NOTICE']
        self.assertEqual(self.paths(self.package('full', files)), ['AUTHORS', 'LICENSE-MIT', 'THIRD_PARTY', 'vendor/NOTICE'])

    def test_license_directories_and_other_notice_names_are_found(self):
        files = ['.licenses/Someone-MIT', 'GZIP-NOTICES.md', 'LICENSE', 'LICENSES/MIT.txt', 'UNLICENSE', 'src/noticed.rs']
        self.assertEqual(self.paths(self.package('full', files)), files[:-1])

    def test_only_the_packages_own_terms_close_a_gap(self):
        for number, files in enumerate([
                ['AUTHORS'], ['NOTICE'], ['THIRD-PARTY-NOTICES.txt'], ['LICENSE-THIRD-PARTY'], ['vendor/LICENSE'],
                ['vendor/LICENSES/MIT.txt'], ['LICENSE-vendored'], ['LICENSES/MIT.txt'], ['.licenses/Someone-MIT'], ['license.rs'],
                ['LICENSE-Apache-2.0'], {'LICENSE': b'Licensed under MIT. See the repository.'}]):
            with self.subTest(files=files):
                package = self.package(f'gap{number}', files)
                with self.assertRaisesRegex(ValueError, 'no license terms'):
                    self.paths(package)
                self.assertEqual(self.paths(package, self.stored(f'gap{number}')), [*files, 'upstream/LICENSE'])
        for number, file in enumerate(['LICENSE-other-bits', '.licenses/Someone-MIT']):
            with self.subTest(pointed=file):
                files = {'LICENSE': f'See {file}.'.encode(), file: TEXT}
                self.assertEqual(self.paths(self.package(f'pointed{number}', files)), sorted(files))
        for number, file in enumerate(['LICENSE', 'UNLICENSE', 'COPYING.md', 'license-mit', 'LICENSE.MIT.txt']):
            with self.subTest(file=file):
                self.assertEqual(self.paths(self.package(f'own{number}', [file])), [file])

    def test_a_git_package_without_a_license_takes_its_repository_files(self):
        (self.dir / 'repo/.git').mkdir(parents=True)
        (self.dir / 'repo/LICENSE').write_bytes(TEXT)
        git = 'git+https://example.test/repo'
        self.assertEqual(self.paths(self.package('repo/crates/a', ['THIRD-PARTY-NOTICES.txt'], git)),
                         ['THIRD-PARTY-NOTICES.txt', 'repository/LICENSE'])
        self.assertEqual(self.paths(self.package('repo/crates/b', ['LICENSE'], git)), ['LICENSE'])

    def test_records_hash_original_bytes_and_text_has_lf(self):
        outputs = attribution.generate([self.package('fine', ['LICENSE'])], {})
        record, = json.loads(outputs['DEPENDENCIES.json'])['packages']
        self.assertEqual(record['notices'][0]['sha256'], hashlib.sha256(TEXT).hexdigest())
        self.assertTrue(outputs['THIRD-PARTY-NOTICES.txt'].endswith(b'--- LICENSE ---\nPermission is hereby granted,\nfree of charge\n'))


if __name__ == '__main__':
    unittest.main()
