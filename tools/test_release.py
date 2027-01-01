"""Tests for tools/release.py, the switched-off release workflow and the signing rehearsal."""
import itertools
import json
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


def jobs(text):
    return dict(re.findall(r'(?m)^  (\w+):\n((?:    .*\n|  #.*\n|\n)+)', text.split('\njobs:\n', 1)[1]))


def switches(text):
    """Each switch with True for on, False for off and None for anything else."""
    job = jobs(text)
    gate = re.findall(r'(?m)^    if: *(.*)$', job['gate'])
    token, attest = (re.findall(rf'(?m)^      {name}: *(.*)$', job['sign']) for name in ('id-token', 'attestations'))
    contents = re.findall(r'(?m)^      contents: *(.*)$', job['draft'])
    pinned = re.findall(r"(?m)^  SIGNER_FINGERPRINT: *(.*)$", text)
    return {
        'SWITCH 1': {(): True, ('${{ false }}',): False}.get(tuple(gate)),
        'SWITCH 2': {('write', 'write'): True, ('none', 'none'): False}.get((*token, *attest)),
        'SWITCH 3': {('write',): True, ('read',): False}.get(tuple(contents)),
        'SWITCH 4': False if pinned == ["''"] else
        len(pinned) == 1 and bool(re.fullmatch(r"'SHA256:[A-Za-z0-9+/]{43}'", pinned[0])) or None,
    }


def refusals(text, releasing, signers):
    """Why these files may not stand together. All switches are off and there is
    no signer, or all are on with a signer and the hold is lifted. How
    RELEASING.md words the hold cannot excuse a switch that is on."""
    states = switches(text)
    reasons = [f'{name} is neither on nor off' for name, state in states.items() if state is None]
    on = [name for name, state in states.items() if state]
    writes = len(re.findall(r'''(?m)^[^#\n]*: *["']?write''', text))
    if writes != 2 * bool(states['SWITCH 2']) + bool(states['SWITCH 3']):
        reasons.append('a permission outside the switches is write')
    if on and len(on) < len(states):
        reasons.append(f'only {", ".join(on)} is on')
    if bool(on) != signers:
        reasons.append('release-signers belongs with the switches')
    if on and r.HOLD in releasing:
        reasons.append('RELEASING.md holds publication')
    return reasons


class Switches(unittest.TestCase):
    """The guard itself, on altered copies of the workflow and RELEASING.md."""
    ON = {
        'SWITCH 1': [('    if: ${{ false }}\n', '')],
        'SWITCH 2': [('id-token: none', 'id-token: write'), ('attestations: none', 'attestations: write')],
        'SWITCH 3': [('draft release.\n      contents: read', 'draft release.\n      contents: write')],
        'SWITCH 4': [("FINGERPRINT: ''", f"FINGERPRINT: 'SHA256:{'a' * 43}'")],
    }
    HOLDS = {'exact': f'# R\n\n{r.HOLD} More.\n', 'reworded': '# R\n\nPublication is disabled.\n', 'missing': '# R\n'}

    @classmethod
    def setUpClass(cls):
        cls.off = (WORKFLOWS / 'release-archives.yml').read_text(encoding='utf-8')
        if any(state is not False for state in switches(cls.off).values()):
            raise unittest.SkipTest('the switches are on, and Workflow checks them')

    def altered(self, *changes):
        text = self.off
        for old, new in changes:
            self.assertEqual(text.count(old), 1, old)
            text = text.replace(old, new)
        return text

    def turned(self, *names):
        return self.altered(*(change for name in names for change in self.ON[name]))

    def test_all_off_passes_however_the_hold_is_worded(self):
        for hold in self.HOLDS.values():
            self.assertEqual(refusals(self.off, hold, False), [])
            self.assertTrue(refusals(self.off, hold, True))

    def test_any_incomplete_set_fails_however_the_hold_is_worded(self):
        for count in range(1, len(self.ON)):
            for names in itertools.combinations(self.ON, count):
                for worded, hold in self.HOLDS.items():
                    for signers in (False, True):
                        with self.subTest(on=names, hold=worded, signers=signers):
                            self.assertTrue(refusals(self.turned(*names), hold, signers))

    def test_all_on_needs_a_signer_and_the_hold_lifted(self):
        text = self.turned(*self.ON)
        self.assertTrue(all(switches(text).values()))
        for worded, hold in self.HOLDS.items():
            self.assertTrue(refusals(text, hold, False), worded)
            self.assertEqual(bool(refusals(text, hold, True)), worded == 'exact', worded)

    def test_half_a_switch_or_another_spelling_fails(self):
        for change in (*self.ON['SWITCH 2'], ('if: ${{ false }}', 'if: ${{ true }}'), ('if: ${{ false }}', 'if: true'),
                       ("FINGERPRINT: ''", 'FINGERPRINT: ${{ vars.F }}'), ('permissions: {}', 'permissions: write-all'),
                       ('actions: read', 'actions: "write"')):
            self.assertTrue(refusals(self.altered(change), self.HOLDS['missing'], False), change)


class Workflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = (WORKFLOWS / 'release-archives.yml').read_text(encoding='utf-8')
        cls.jobs = jobs(cls.text)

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

    def test_the_switches_are_all_off_or_all_on(self):
        releasing = (ROOT / 'RELEASING.md').read_text(encoding='utf-8')
        self.assertEqual(refusals(self.text, releasing, (ROOT / 'release-signers').exists()), [])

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


class Draft(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name)
        self.dist = self.dir / 'dist'
        self.dist.mkdir()
        targets = [target for target in d.TARGETS if target != 'x86_64-apple-darwin']
        for name in (r.provenance_name(VERSION), *(d.archive_name(VERSION, target) for target in targets)):
            (self.dist / name).write_text(name, encoding='utf-8')
        d.write_sums(self.dist, [path.name for path in self.dist.iterdir()])
        (self.dist / r.SIGNATURE).write_text('signature', encoding='utf-8')

    def release(self, tag=f'v{VERSION}', draft=True):
        return {'tag_name': tag, 'draft': draft, 'assets': [
            {'name': path.name, 'state': 'uploaded', 'digest': f'sha256:{d.sha256(path)}'}
            for path in sorted(self.dist.iterdir())]}

    def check(self, *releases, dist=None):
        listed = self.dir / 'releases.json'
        listed.write_text(json.dumps([[self.release('v0.1.0', False)], list(releases)]), encoding='utf-8')
        return r.draft(listed, VERSION, dist)

    def test_a_release_or_leftover_draft_stops_a_new_one(self):
        self.assertIn('no release', self.check())
        for draft, kind in ((True, 'a draft'), (False, 'a published release')):
            with self.assertRaisesRegex(d.Failure, f'{kind} for v{VERSION} exists already'):
                self.check(self.release(draft=draft))

    def test_only_a_complete_draft_passes(self):
        self.assertIn('holds all 8 files', self.check(self.release(), dist=self.dist))
        half, stuck, other = self.release(), self.release(), self.release()
        half['assets'].pop()
        stuck['assets'][0]['state'] = 'starter'
        other['assets'][0]['digest'] = None
        extra = self.release()
        extra['assets'].append({'name': 'extra', 'state': 'uploaded', 'digest': 'sha256:0'})
        for release in (half, stuck, other, extra):
            with self.assertRaisesRegex(d.Failure, 'incomplete or differs in'):
                self.check(release, dist=self.dist)
        for releases in ((), (self.release(draft=False),), (self.release(), self.release())):
            with self.assertRaisesRegex(d.Failure, 'expected one draft'):
                self.check(*releases, dist=self.dist)

    def test_the_text_names_the_systems_left_out(self):
        (self.dir / 'CHANGELOG.md').write_text(f'## {VERSION} \u2014 2026-01-02\n\n- A thing\n', encoding='utf-8')
        self.assertEqual(r.notes(self.dir, VERSION, self.dist),
                         '- A thing\n\nThis release has no archive for `x86_64-apple-darwin`.\n')
        (self.dist / d.archive_name(VERSION, 'x86_64-apple-darwin')).write_text('x', encoding='utf-8')
        d.write_sums(self.dist, [path.name for path in self.dist.iterdir() if not path.name.startswith('SHA256')])
        self.assertEqual(r.notes(self.dir, VERSION, self.dist), '- A thing\n')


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
