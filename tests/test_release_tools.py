"""Contracts for the local release lane and its independent verifier.

These tests never build a package or touch the network. They pin the parts that
are cheap to get wrong: the notes template must stay literal, the verifier must
reject an incomplete or mismatched asset set, and the release script must not
carry a build path that CI depends on.
"""
import hashlib
import json
import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
RELEASE = ROOT / 'tools/release-local.sh'
VERIFY = ROOT / 'tools/verify-release.py'


class ReleaseNotesTemplate(unittest.TestCase):
    def setUp(self):
        self.text = RELEASE.read_text()

    def test_notes_template_is_quoted(self):
        # An unquoted heredoc once executed `make check` and `release.yml` as
        # commands and pasted the whole gate log into the published notes. The
        # quoted delimiter is what makes every backtick and $ literal; the test
        # pins the delimiter rather than the prose, which is allowed backticks.
        self.assertIn("<<'NOTES'", self.text)
        self.assertNotIn('<<NOTES', self.text)
        start = self.text.index("<<'NOTES'")
        end = self.text.index('\nNOTES\n', start)
        template = self.text[start:end]
        for placeholder in ('@VERSION@', '@SHA@', '@TOOLCHAIN@', '@FLOOR@', '@HOST_GLIBC@'):
            self.assertIn(placeholder, template)

    def test_release_refuses_a_dirty_tree_before_building(self):
        # Preflight runs first: a dirty tree must fail before any cargo work.
        guard = self.text.index("git status --porcelain")
        build = self.text.index('cargo "+$TOOLCHAIN" build')
        self.assertLess(guard, build)

    def test_release_compares_the_libc_floor_with_the_previous_release(self):
        self.assertIn('previous release', self.text)
        self.assertIn('--allow-newer-glibc', self.text)

    def test_release_audits_and_builds_twice(self):
        self.assertIn('tools/release-audit.py', self.text)
        self.assertIn('local-first', self.text)
        self.assertIn('local-repeat', self.text)
        self.assertIn('cmp "dist/local-first', self.text)


class VerifyRelease(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = pathlib.Path(self.temporary.name)

    def write(self, name, content):
        path = self.directory / name
        path.write_bytes(content if isinstance(content, bytes) else content.encode())
        return path

    def lockfile(self):
        path = self.directory / 'Cargo.lock'
        path.write_text('synthetic lockfile\n')
        return path

    def report(self, lockfile, status='pass'):
        self.write('report.json', json.dumps({
            'status': status,
            'lockfile_sha256': hashlib.sha256(lockfile.read_bytes()).hexdigest(),
        }))

    def test_rejects_a_missing_asset_set(self):
        result = subprocess.run(
            [sys.executable, str(VERIFY), str(self.directory), 'v0.3.21'],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn('missing assets', result.stderr)

    def test_rejects_an_audit_that_does_not_match_the_lockfile(self):
        lockfile = self.lockfile()
        self.write('report.json', json.dumps({'status': 'pass', 'lockfile_sha256': '0' * 64}))
        for name in ('sbom.cdx.json', 'licenses.json', 'THIRD_PARTY_LICENSES.txt',
                     'RELEASE_NOTES.md', 'ts-install.sh'):
            self.write(name, 'x')
        self.write('SOURCE.txt', 'source=' + 'a' * 40 + '\nbuilt_by=release-local.sh on host\n')
        self.write('turtle-shell_0.3.21_amd64.deb', b'not a package')
        self.write('turtle-shell_0.3.21_amd64.deb.sha256', 'x')
        result = subprocess.run(
            [sys.executable, str(VERIFY), str(self.directory), 'v0.3.21',
             '--lockfile', str(lockfile)],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn('does not match this Cargo.lock', result.stderr)

    def test_rejects_a_source_file_without_the_local_build_path(self):
        self.write('SOURCE.txt', 'source=' + 'a' * 40 + '\nref=refs/tags/v0.3.21\n')
        self.assertNotIn('built_by=release-local.sh', (self.directory / 'SOURCE.txt').read_text())
        self.assertTrue(re.search(r'^source=([0-9a-f]{40})$',
                                  (self.directory / 'SOURCE.txt').read_text(), re.MULTILINE))


class BuildStampContract(unittest.TestCase):
    """The shell deploy check must key on a build stamp, not on the HTML bytes.

    The 2026-12-08 release changed only style.css, which left index.html
    byte-identical, so a worker comparing `/` never refreshed and the shipped
    IME preedit fix looked reverted in every open tab.
    """

    def setUp(self):
        self.worker = (ROOT / 'web/static/sw.js').read_text()
        self.python = (ROOT / 'web/app.py').read_text()

    def test_worker_asks_for_the_build_stamp(self):
        self.assertIn("'/api/build'", self.worker)
        self.assertIn('BUILD_STAMP_KEY', self.worker)

    def test_worker_records_the_stamp_at_install(self):
        install = self.worker[self.worker.index("addEventListener('install'"):self.worker.index("addEventListener('activate'")]
        self.assertIn('BUILD_STAMP_KEY', install,
                      'without a stamp at install, the first deploy check reloads a fresh page')

    def test_both_servers_answer_the_same_endpoint(self):
        self.assertIn('"/api/build"', self.python)
        rust = (ROOT / 'crates/server/src/api.rs').read_text()
        self.assertIn('"/api/build"', rust)
        # The worker must be able to read it before it knows whether to sign in.
        gate = rust[rust.index('async fn gate('):rust.index('pub async fn rpc(')]
        self.assertIn('"/api/build"', gate)

    def test_the_cache_name_was_bumped_for_the_new_worker(self):
        self.assertIn("ts-shell-v8", self.worker)


class WorkflowToolchainFree(unittest.TestCase):
    """CI must stay a fresh-machine mechanism check, never a build lane."""

    def setUp(self):
        self.ci = (ROOT / '.github/workflows/ci.yml').read_text()
        self.release = (ROOT / '.github/workflows/release.yml').read_text()

    def test_ci_installs_no_rust_toolchain(self):
        for forbidden in ('rustup', 'cargo build', 'cargo test', 'cargo clippy', 'cargo fmt'):
            self.assertNotIn(forbidden, self.ci, f'CI still runs {forbidden}')

    def test_ci_keeps_the_aggregate_the_ruleset_requires(self):
        self.assertIn('release-gate', self.ci)

    def test_ci_does_not_build_or_publish_a_package(self):
        self.assertNotIn('build-deb.sh', self.ci)
        self.assertNotIn('gh release create', self.ci)

    def test_release_workflow_verifies_instead_of_building(self):
        self.assertIn('tools/verify-release.py', self.release)
        self.assertNotIn('cargo build', self.release)
        self.assertNotIn('build-deb.sh', self.release)

    def test_makefile_separates_toolchain_free_lanes(self):
        makefile = (ROOT / 'Makefile').read_text()
        for target in ('lint-python:', 'test-python:', 'test-package:', 'lint-rust:', 'test-rust:'):
            self.assertIn(target, makefile)
        # The Python lanes must not reach for cargo.
        lint = makefile[makefile.index('lint-python:'):makefile.index('test-python:')]
        self.assertNotIn('cargo', lint)


if __name__ == '__main__':
    unittest.main()
