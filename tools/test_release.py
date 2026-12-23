"""Tests for tools/release.py, the switched-off release workflow and the signing rehearsal."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

import distribution as d
import release as r

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / '.github' / 'workflows'
VERSION = '9.9.9'
TAG = f'refs/tags/v{VERSION}'


class Gate(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.repo = Path(temp.name)
        self.write('Cargo.toml', f'[package]\nname = "x"\nversion = "{VERSION}"\n')
        self.write('RELEASING.md', '# Releasing ob\n')
        self.write('CHANGELOG.md', f'# Changelog\n\n## {VERSION} \u2014 2026-01-02\n\n### Added\n\n- A thing\n\n## 9.9.8 \u2014 2026-01-01\n\nOld\n')
        self.git('init', '-q', '-b', 'line')
        self.commit()

    def write(self, name, text):
        (self.repo / name).write_text(text, encoding='utf-8')

    def git(self, *args):
        env = {'PATH': os.environ['PATH'], 'HOME': str(self.repo), 'GIT_CONFIG_NOSYSTEM': '1',
               'GIT_AUTHOR_NAME': 't', 'GIT_AUTHOR_EMAIL': 't@t.invalid',
               'GIT_COMMITTER_NAME': 't', 'GIT_COMMITTER_EMAIL': 't@t.invalid'}
        return subprocess.run(['git', '-C', str(self.repo), *args], env=env, check=True, capture_output=True,
                              text=True).stdout.strip()

    def commit(self):
        self.git('add', '-A')
        self.git('commit', '-q', '--allow-empty', '-m', 'c')

    def gate(self, version=VERSION, ref=TAG):
        return r.gate(self.repo, version, ref, 'line')

    def refused(self, reason, **args):
        with self.assertRaisesRegex(d.Failure, reason):
            self.gate(**args)

    def test_an_annotated_tag_on_the_branch_passes(self):
        self.git('tag', '-a', f'v{VERSION}', '-m', 'release')
        self.assertEqual(self.gate(), self.git('rev-parse', 'HEAD'))

    def test_the_hold_refuses(self):
        self.write('RELEASING.md', f'# Releasing ob\n\n{r.HOLD} More.\n')
        self.commit()
        self.git('tag', '-a', f'v{VERSION}', '-m', 'release')
        self.refused('publication is disabled')

    def test_another_version_ref_or_shape_is_refused(self):
        self.git('tag', '-a', f'v{VERSION}', '-m', 'release')
        self.refused('Cargo.toml declares', version='9.9.8')
        self.refused('not a version', version='9.9')
        self.refused('started from refs/heads/line', ref='refs/heads/line')

    def test_a_missing_or_lightweight_tag_is_refused(self):
        self.refused('cat-file')
        self.git('tag', f'v{VERSION}')
        self.refused('not an annotated tag')

    def test_a_tag_on_another_commit_is_refused(self):
        self.git('tag', '-a', f'v{VERSION}', '-m', 'release')
        self.commit()
        self.refused('does not name the checked out commit')

    def test_a_commit_off_the_branch_is_refused(self):
        self.git('checkout', '-q', '-b', 'side')
        self.commit()
        self.git('tag', '-a', f'v{VERSION}', '-m', 'release')
        self.refused('is not on line')

    def test_an_undated_changelog_entry_is_refused(self):
        self.write('CHANGELOG.md', f'## {VERSION} (working draft)\n\n- A thing\n')
        self.refused('no dated entry')

    def test_the_notes_are_one_entry(self):
        self.assertEqual(r.changelog_entry(self.repo, VERSION), '### Added\n\n- A thing\n')

    def test_this_checkout_is_refused_while_the_hold_stands(self):
        if r.HOLD in (ROOT / 'RELEASING.md').read_text(encoding='utf-8'):
            with self.assertRaisesRegex(d.Failure, 'publication is disabled'):
                r.gate(ROOT, VERSION, TAG, 'HEAD')


class Workflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = (WORKFLOWS / 'release-archives.yml').read_text(encoding='utf-8')
        body = cls.text.split('\njobs:\n', 1)[1]
        cls.jobs = dict(re.findall(r'(?m)^  (\w+):\n((?:    .*\n|  #.*\n|\n)+)', body))
        cls.held = r.HOLD in (ROOT / 'RELEASING.md').read_text(encoding='utf-8')

    def test_only_a_person_can_start_it(self):
        events = re.search(r'(?m)^on:\n((?:  .*\n)+)', self.text)[1]
        self.assertEqual(re.findall(r'(?m)^  (\w+):', events), ['workflow_dispatch'])

    def test_no_other_workflow_can_release(self):
        for path in WORKFLOWS.iterdir():
            if path.name != 'release-archives.yml':
                text = path.read_text(encoding='utf-8')
                self.assertNotRegex(text, r'(?m)^ +(?:tags|release|workflow_call|workflow_dispatch):', path.name)
                for word in ('gh release', ': write'):
                    self.assertNotIn(word, text, path.name)

    def test_every_job_waits_for_the_gate(self):
        self.assertEqual(list(self.jobs), ['gate', 'build', 'assemble', 'sign', 'draft'])
        for name, before in (('build', 'gate'), ('assemble', 'build'), ('sign', 'assemble'), ('draft', 'sign')):
            self.assertIn(f'    needs: {before}\n', self.jobs[name])
            self.assertNotRegex(self.jobs[name], r'(?m)^    if:')
        for word in ('always()', 'failure()', 'cancelled()'):
            self.assertNotIn(word, self.text)

    def test_every_switch_is_off_while_publication_is_held(self):
        if not self.held:
            self.skipTest('RELEASING.md no longer holds publication')
        self.assertIn('    if: ${{ false }}\n', self.jobs['gate'])
        self.assertNotRegex(self.text, r'(?m)^[^#\n]*: write\b')
        self.assertIn("\n  SIGNER_FINGERPRINT: ''\n", self.text)
        self.assertFalse((ROOT / 'release-signers').exists())

    def test_the_docs_name_every_switch(self):
        docs = (ROOT / 'docs' / 'releasing-archives.md').read_text(encoding='utf-8')
        switches = set(re.findall(r'(?m)^ +# (SWITCH \d)', self.text))
        self.assertEqual(switches, {f'SWITCH {n}' for n in range(1, 5)})
        for switch in switches:
            self.assertIn(switch, docs)

    def test_permissions_stay_apart(self):
        self.assertIn('\npermissions: {}\n', self.text)
        for name, job in self.jobs.items():
            self.assertIn('    permissions:\n', job)
            self.assertEqual('secrets.' in job, name == 'sign')
            self.assertEqual('environment: release' in job, name == 'sign')
            self.assertEqual('id-token' in job, name == 'sign')
            self.assertEqual('cargo ' in job, name == 'build')

    def test_the_result_is_a_draft_for_an_existing_tag(self):
        self.assertEqual(self.text.count('gh release'), 1)
        self.assertIn('--draft --verify-tag', self.jobs['draft'])
        for word in ('git push', 'git tag', 'cargo publish', 'npm publish', '--latest'):
            self.assertNotIn(word, self.text)

    def test_it_builds_the_targets_the_distribution_check_rehearses(self):
        entry = r'- runner: (\S+)\n\s+target: (\S+)\n\s+required: (true|false)\n'
        check = (WORKFLOWS / 'distribution-check.yml').read_text(encoding='utf-8')
        self.assertEqual(sorted(re.findall(entry, self.text)), sorted(re.findall(entry, check)))
        self.assertEqual(len(re.findall(entry, self.text)), len(d.TARGETS))

    def test_actions_are_pinned_and_checkouts_keep_no_credentials(self):
        uses = re.findall(r'uses: (.*)', self.text)
        for action in uses:
            self.assertRegex(action, r'^[\w./-]+@[0-9a-f]{40} # \S+$')
        ci = set(re.findall(r'uses: (.*)', (WORKFLOWS / 'ci.yml').read_text(encoding='utf-8')))
        shared = {action.split('@')[0] for action in ci}
        self.assertLessEqual({action for action in uses if action.split('@')[0] in shared}, ci)
        self.assertEqual(self.text.count('uses: actions/checkout@'), self.text.count('persist-credentials: false'))

    def test_run_steps_take_values_from_the_environment(self):
        for block in re.findall(r'(?m)^        run: \|\n((?:          .*\n|\n)+)', self.text):
            self.assertNotIn('${{', block)
        self.assertNotRegex(self.text, r'(?m)^        run: [^|\n]*\$\{\{')


class Rehearsal(unittest.TestCase):
    @unittest.skipUnless(shutil.which('ssh-keygen'), 'ssh-keygen is not on PATH')
    def test_every_case_goes_as_expected(self):
        result = subprocess.run([sys.executable, '-B', str(ROOT / 'tools' / 'rehearse_signing.py')],
                                capture_output=True, text=True, timeout=300)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_the_tools_have_no_network_or_publishing_path(self):
        for name in ('release.py', 'rehearse_signing.py', 'check-archive-signature.py'):
            text = (ROOT / 'tools' / name).read_text(encoding='utf-8')
            self.assertFalse(re.findall(r'(?m)^\s*(?:import|from)\s+(?:urllib|http|socket|ssl|ftplib|smtplib)\b', text))
            for command in ('cargo publish', 'npm publish', 'git push', 'gh release'):
                self.assertNotIn(command, text)


if __name__ == '__main__':
    unittest.main()
