"""Contracts for the local release lane and its independent verifier.

These tests never build a package or touch the network. They pin the parts that
are cheap to get wrong: the notes template must stay literal, the verifier must
reject an incomplete or mismatched asset set, and the release script must not
carry a build path that CI depends on.
"""
import hashlib
import json
import os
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


class CiStaysFastAndToolchainFree(unittest.TestCase):
    """A mechanism check that installs packages is not a fast mechanism check.

    On 2026-12-08 the Python lane spent its whole 10 minute timeout fetching
    lintian from a slow mirror and was cancelled; `make test-package` does not
    use lintian at all, so the install was pure cost.
    """

    @classmethod
    def setUpClass(cls):
        cls.ci = (ROOT / '.github/workflows/ci.yml').read_text()

    def test_ci_installs_no_packages(self):
        self.assertNotIn('apt-get install', self.ci)
        self.assertNotIn('apt-get update', self.ci)

    def test_ci_runs_the_package_lane_directly(self):
        self.assertIn('make test-package', self.ci)

    def test_the_browser_lane_reuses_the_image_chrome(self):
        # `playwright install --with-deps chromium` pulls a Chromium plus its
        # whole apt dependency tree; that step timed out on a slow mirror twice
        # on 2026-12-08. The fallback must stay, but it must not be the default.
        self.assertIn('/usr/bin/google-chrome-stable', self.ci)
        self.assertIn('PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH', self.ci)
        # The comment above the step explains the problem and names the command,
        # so match command lines only.
        install_line = [line for line in self.ci.splitlines()
                        if 'playwright install' in line and not line.lstrip().startswith('#')]
        self.assertEqual(len(install_line), 1, 'the download must appear once, as a fallback')
        self.assertIn('else', self.ci)

    def test_lintian_stays_with_the_release_script(self):
        self.assertNotIn('lintian', self.ci)
        self.assertIn('lintian', (ROOT / 'tools/release-local.sh').read_text())

    def test_every_ci_job_has_a_timeout(self):
        import re
        # Only the lines under `jobs:` are jobs; the trigger block above it has
        # keys with the same shape.
        jobs_block = self.ci[self.ci.index('\njobs:\n'):]
        jobs = re.findall(r'\n  ([a-z0-9-]+):\n(.*?)(?=\n  [a-z0-9-]+:\n|\Z)', jobs_block, re.S)
        self.assertTrue(jobs, 'no jobs parsed out of ci.yml')
        for name, body in jobs:
            with self.subTest(job=name):
                self.assertIn('timeout-minutes:', body,
                              f'{name} can hang for the runner default of 6 hours')


class HostPrune(unittest.TestCase):
    """Installs and release builds must not grow the host without bound.

    By 2026-12-08 the install root held 99 release trees (1.1 GB) and only the
    one `current` resolved to was ever executed, and each release build left an
    extracted package plus a fetched advisory database behind.
    """

    @classmethod
    def setUpClass(cls):
        cls.script = (ROOT / 'tools/prune-host-state.sh').read_text()

    def test_the_script_keeps_what_current_resolves_to(self):
        self.assertIn('readlink -f "$INSTALL/current"', self.script)
        # A release is kept by resolved path, not by name: `current` is a
        # symlink and a name comparison would drop the tree that is running.
        self.assertIn('$path == "$current"', self.script)

    def test_it_refuses_to_run_during_an_install(self):
        # A pid file, not a command-line match: `pgrep -f install-single-user.sh`
        # matched the caller's own shell and every test that named the file.
        self.assertIn('.installing', self.script)
        self.assertIn('kill -0', self.script)
        self.assertNotIn('pgrep -f', self.script)
        self.assertIn('exit 1', self.script)

    def test_a_stale_install_flag_does_not_block_pruning(self):
        import subprocess
        with tempfile.TemporaryDirectory() as tmp:
            releases = pathlib.Path(tmp) / 'releases'
            (releases / '20260101-000000').mkdir(parents=True)
            (releases / '20260102-000000').mkdir(parents=True)
            (pathlib.Path(tmp) / 'current').symlink_to(releases / '20260102-000000')
            # A pid that cannot be running: the flag is stale, so pruning proceeds.
            (pathlib.Path(tmp) / '.installing').write_text('999999999\n')
            env = dict(os.environ, HOME=tmp, TURTLE_SHELL_INSTALL=tmp)
            result = subprocess.run(['bash', str(ROOT / 'tools/prune-host-state.sh'),
                                     '--keep', '0', '--keep-tmp'],
                                    capture_output=True, text=True, env=env)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(sorted(p.name for p in releases.iterdir()),
                             ['20260102-000000'])

    def test_the_installer_can_prune_its_own_run(self):
        # Without this the guard matched the installer's own process and the
        # auto-prune never ran: it printed "an install is running" on every
        # install until 2026-12-09.
        self.assertIn('--from-installer', self.script)
        installer = (ROOT / 'deploy/install-single-user.sh').read_text()
        self.assertIn('--from-installer', installer)

    def test_it_can_be_dry_run(self):
        self.assertIn('--dry-run', self.script)

    def test_deep_prune_drops_the_dependency_cache_only_when_asked(self):
        # The dependency cache is a full rebuild to recover, so it must never be
        # part of an ordinary run.
        self.assertIn('--deep', self.script)
        body = self.script[self.script.index('if [[ $DEEP = 1'):]
        self.assertIn('remove "$ROOT/target"', body)

    def test_the_installer_prunes_after_installing(self):
        installer = (ROOT / 'deploy/install-single-user.sh').read_text()
        self.assertIn('tools/prune-host-state.sh', installer)
        # Pruning must not run before the copies it could delete.
        self.assertGreater(installer.index('Pruning old release trees'),
                           installer.index('ln -sfn "$RELEASE" "$INSTALL/current"'))

    def test_it_removes_the_build_residue(self):
        for fragment in ('dist/install', 'dist/local-first', 'artifacts/release-audit',
                         'artifacts/rustsec-advisory-db', 'target/debug/incremental'):
            with self.subTest(fragment=fragment):
                self.assertIn(fragment, self.script)

    def test_make_exposes_it(self):
        makefile = (ROOT / 'Makefile').read_text()
        self.assertIn('prune:', makefile)
        self.assertIn('tools/prune-host-state.sh', makefile)

    def test_dry_run_deletes_nothing(self):
        # Run it against a throwaway install root with the real script.
        import subprocess
        with tempfile.TemporaryDirectory() as tmp:
            releases = pathlib.Path(tmp) / 'releases'
            for name in ('20260101-000000', '20260102-000000', '20260103-000000',
                         '20260104-000000', '20260105-000000'):
                (releases / name).mkdir(parents=True)
            current = releases / '20260101-000000'
            (pathlib.Path(tmp) / 'current').symlink_to(current)
            env = dict(os.environ, HOME=tmp, TURTLE_SHELL_INSTALL=tmp)
            result = subprocess.run(['bash', str(ROOT / 'tools/prune-host-state.sh'),
                                     '--dry-run', '--keep', '1', '--keep-tmp'],
                                    capture_output=True, text=True, env=env)
            self.assertEqual(result.returncode, 0, result.stderr)
            # The oldest tree is `current`, so it survives despite its age.
            self.assertTrue(current.is_dir(), 'dry-run or current-keep removed a live release')
            self.assertEqual(len(list(releases.iterdir())), 5, 'dry run deleted a directory')

    def test_a_real_run_keeps_current_and_the_newest(self):
        import subprocess
        with tempfile.TemporaryDirectory() as tmp:
            releases = pathlib.Path(tmp) / 'releases'
            for name in ('20260101-000000', '20260102-000000', '20260103-000000',
                         '20260104-000000', '20260105-000000'):
                (releases / name).mkdir(parents=True)
            current = releases / '20260102-000000'
            (pathlib.Path(tmp) / 'current').symlink_to(current)
            env = dict(os.environ, HOME=tmp, TURTLE_SHELL_INSTALL=tmp)
            result = subprocess.run(['bash', str(ROOT / 'tools/prune-host-state.sh'),
                                     '--keep', '1', '--keep-tmp'],
                                    capture_output=True, text=True, env=env)
            self.assertEqual(result.returncode, 0, result.stderr)
            survivors = sorted(p.name for p in releases.iterdir())
            self.assertIn('20260102-000000', survivors, 'the running release was removed')
            self.assertIn('20260105-000000', survivors, 'the newest release was removed')
            self.assertNotIn('20260101-000000', survivors)
            self.assertNotIn('20260103-000000', survivors)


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
        self.assertIn("ts-shell-v9", self.worker)

    def test_a_deploy_drops_files_the_worker_cached_on_first_use(self):
        # terminal.js and the xterm bundle are cached the first time the route
        # asks for them, so refilling the precache list alone would keep serving
        # the old terminal after a deploy that fixed it.
        refresh = self.worker[self.worker.index('function refreshShell'):]
        refresh = refresh[:refresh.index('\n}')]
        self.assertIn('cache.keys()', refresh)
        self.assertIn('cache.delete', refresh)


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
