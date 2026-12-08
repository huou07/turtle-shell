import contextlib
import base64
import http.server
import importlib.util
import io
import os
import re
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


launcher = load_module("dsh_dashboard_launcher", ROOT / "deploy/dsh-dashboard-launcher.py")


class CleanInstallTests(unittest.TestCase):
    def test_health_checker_executes_dsh_cookie_flow_and_named_http_checks(self):
        expected_auth = "Basic " + base64.b64encode(b"synthetic-user:synthetic-password").decode()

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path.startswith("/?token="):
                    self.send_response(302)
                    self.send_header("Location", "/")
                    self.send_header("Set-Cookie", "session=synthetic; Path=/")
                    self.end_headers()
                elif self.path == "/":
                    self.send_response(200 if self.headers.get("Cookie") == "session=synthetic" else 401)
                    self.end_headers()
                elif self.path == "/global/health":
                    self.send_response(200 if self.headers.get("Authorization") == expected_auth else 401)
                    self.end_headers()
                elif self.path in {"/dashboard", "/litellm", "/omniroute"}:
                    self.send_response(200)
                    self.end_headers()
                else:
                    self.send_response(404)
                    self.end_headers()

            def log_message(self, *_args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            base_url = f"http://127.0.0.1:{server.server_port}"
            with tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                env_file = root / "opencode.env"
                env_file.write_text(
                    "OPENCODE_SERVER_USERNAME=synthetic-user\n"
                    "OPENCODE_SERVER_PASSWORD=synthetic-password\n"
                )
                token_file = root / "dsh-url"
                token_file.write_text("/?token=" + "A" * 40 + "\n")
                result = subprocess.run(
                    [
                        sys.executable,
                        str(ROOT / "deploy/check-user-app-health.py"),
                        "--opencode-env", str(env_file),
                        "--dsh-token-file", str(token_file),
                        "--dsh-url", base_url,
                        "--dashboard-url", base_url + "/dashboard",
                        "--opencode-url", base_url + "/global/health",
                        "--litellm-url", base_url + "/litellm",
                        "--omniroute-url", base_url + "/omniroute",
                        "--timeout", "5",
                        "--interval", "0.01",
                    ],
                    capture_output=True,
                    text=True,
                    timeout=8,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                for name in ("dashboard", "OpenCode Web", "LiteLLM", "OmniRoute", "DSH Web"):
                    self.assertIn(name, result.stdout)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def test_dsh_launcher_saves_only_scoped_url_and_never_logs_token(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "url"
            launcher.URL_FILE = path
            token = "A" * 40
            stdout = io.StringIO()
            with contextlib.redirect_stderr(stdout):
                launcher.save_url(f"dsh web: http://127.0.0.1:3080/?token={token}")
            self.assertEqual(path.read_text(), f"/?token={token}\n")
            self.assertEqual(path.stat().st_mode & 0o777, 0o640)
            self.assertNotIn(token, stdout.getvalue())
            path.unlink()
            with self.assertRaises(launcher.PublicationError):
                launcher.save_url(f"dsh web: http://0.0.0.0:3080/?token={token}")
            self.assertFalse(path.exists())

    def test_dsh_publication_failure_is_sanitized_and_cleans_temporary_file(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = root / "url"
            token = "fixture-secret-" * 4
            with patch.object(launcher, "URL_FILE", path), patch.object(launcher.os, "replace", side_effect=PermissionError(token)):
                with self.assertRaises(launcher.PublicationError) as caught:
                    launcher.save_url(f"dsh web: http://127.0.0.1:3080/?token={token}")
            self.assertNotIn(token, str(caught.exception))
            self.assertEqual(list(root.iterdir()), [])

    def test_launcher_trusts_the_relay_the_pinned_and_the_lan_authority(self):
        with patch.object(launcher, "interface_host", side_effect=lambda name: {"wg0": "10.8.0.1:3080", "wlp0s20f3": "192.168.1.8:3080"}.get(name)):
            with patch.dict(os.environ, {"DSH_TRUSTED_HOST": "relay.example:3080", "DSH_LAN_INTERFACE": "wlp0s20f3"}):
                trusted = launcher.trusted_hosts()
        self.assertEqual(trusted, ["relay.example:3080", "10.8.0.1:3080", "192.168.1.8:3080"])

    def test_launcher_reports_a_relay_that_never_appears(self):
        stderr = io.StringIO()
        with patch.object(launcher, "interface_host", return_value=None), patch.dict(os.environ, {"DSH_TRUST_WAIT": "0"}), contextlib.redirect_stderr(stderr):
            with patch.object(launcher, "TRUST_WAIT_SECONDS", 0.0):
                trusted = launcher.trusted_hosts()
        self.assertEqual(trusted, [])
        self.assertIn("no address", stderr.getvalue())

    def test_single_user_installer_ships_the_reviewed_launcher_and_no_dead_scanner(self):
        installer = (ROOT / "deploy/install-single-user.sh").read_text()
        self.assertIn('LAUNCHER=$REPO/deploy/dsh-dashboard-launcher.py', installer)
        self.assertNotIn("gitleaks", installer)
        self.assertNotIn("TS_SCANNER_CONFIG", installer)
        # A NOPASSWD sudoers rule must not be defeated by `sudo -v` asking for a
        # password the owner never has to type.
        self.assertIn("sudo -n true 2>/dev/null || sudo -v", installer)

    def test_single_user_installer_never_stops_a_running_harness(self):
        # The owner ruled out taking DeepSeek Harness down during an upgrade. The
        # old script ran `systemctl --user disable --now dsh.service
        # opencode-web.service` before rewriting those units, which stopped the
        # live harness every time the installer ran.
        installer = (ROOT / "deploy/install-single-user.sh").read_text()
        self.assertNotIn(
            'OLD_USER_UNITS="dsh.service opencode-web.service',
            installer,
            "dsh.service and opencode-web.service are the units this script writes; "
            "retiring them as pre-rename leftovers stops the live harness",
        )
        self.assertNotIn(
            'systemctl --user start turtle-shell.service dsh.service opencode-web.service',
            installer,
        )
        # A port that is already served is left alone, and the rollback path only
        # touches the two units this run started.
        self.assertIn('port_busy', installer)
        rollback = installer[installer.index('rollback() {'):installer.index('log "Stopping packaged services"')]
        self.assertNotIn('dsh.service', rollback)
        self.assertNotIn('opencode-web.service', rollback)

    def test_dsh_launcher_stops_child_and_exits_nonzero_when_handoff_fails(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            fake_dsh = root / "dsh"
            fake_dsh.write_text("#!/bin/sh\necho 'dsh web: http://127.0.0.1:3080/?token=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'\nexec sleep 60\n")
            fake_dsh.chmod(0o700)
            stderr = io.StringIO()
            with patch.object(launcher, "DSH", fake_dsh), patch.object(launcher, "URL_FILE", root / "missing/url"), patch.object(launcher, "wg_trusted_host", return_value=None), contextlib.redirect_stderr(stderr):
                self.assertEqual(launcher.main(), 1)
            self.assertIn("publication failed", stderr.getvalue())
            self.assertNotIn("A" * 40, stderr.getvalue())

    def test_owner_units_launch_the_packaged_apps_directly(self):
        dsh = (ROOT / "deploy/units/dsh.service").read_text()
        opencode = (ROOT / "deploy/units/opencode-web.service").read_text()
        for text in (dsh, opencode):
            self.assertIn("After=turtle-shell-helper.service", text)
            self.assertIn("EnvironmentFile=/home/huou07/.config/turtle-shell/dashboard.env", text)
            self.assertNotIn("ts-server worker", text)
            self.assertIn("UMask=0077", text)
            self.assertIn("WantedBy=default.target", text)
        self.assertIn("libexec/dsh-dashboard-launcher.py", dsh)
        self.assertIn("opencode web --hostname 127.0.0.1 --port 4097", opencode)
        self.assertIn("EnvironmentFile=/home/huou07/.config/turtle-shell/opencode-web.env", opencode)
        self.assertNotIn("--pure", opencode)
        self.assertNotIn("sudo", dsh + opencode)
        self.assertNotIn("0.0.0.0", dsh + opencode)

    def test_kiri_units_are_pinned_private_and_runtime_independent(self):
        units = sorted((ROOT / "deploy/kiri").glob("*.service"))
        self.assertEqual(len(units), 5)
        for unit in units:
            text = unit.read_text()
            # The CLI must come from Kiri, not from a Docker package that may be removed.
            self.assertIn("/usr/libexec/kiri/docker", text)
            self.assertNotIn("/usr/bin/docker", text)
            self.assertIn("Environment=DOCKER_HOST=unix:///run/kiri/docker.sock", text)
            self.assertIn("--network host", text)
            self.assertNotIn("0.0.0.0", text)
        litellm = (ROOT / "deploy/kiri/kiri-litellm-proxy.service").read_text()
        omni = (ROOT / "deploy/kiri/kiri-omniroute.service").read_text()
        self.assertIn("ghcr.io/berriai/litellm:v1.104.2", litellm)
        self.assertIn("--user 1000:1000", litellm)
        self.assertIn("--host 127.0.0.1", litellm)
        self.assertIn("diegosouzapw/omniroute:3.8.51", omni)
        self.assertIn("--user 1000:1000", omni)
        self.assertIn("OMNIROUTE_HOSTNAME=127.0.0.1", omni)
        self.assertIn("LIVE_WS_ALLOWED_ORIGINS=http://10.8.0.1:20128", omni)
        self.assertIn("postgres:16", (ROOT / "deploy/kiri/kiri-litellm-db.service").read_text())
        self.assertIn("redis:8.6.5-alpine", (ROOT / "deploy/kiri/kiri-omniroute-redis.service").read_text())
        self.assertIn("INSECURE=true", (ROOT / "deploy/kiri/kiri-wg-easy.service").read_text())

    def test_no_shipped_unit_orders_after_a_target_it_installs_into(self):
        # systemd drops such start jobs at boot ("Found ordering cycle"), which is
        # how the dashboard stayed dead after every reboot until 2026-11-23.
        units = sorted(ROOT.glob("deploy/package/*.service")) + \
            sorted(ROOT.glob("deploy/systemd/*.service"))
        self.assertTrue(units)
        for path in units:
            wanted, after = set(), set()
            for line in path.read_text().splitlines():
                if line.startswith("WantedBy="):
                    wanted.update(line.partition("=")[2].split())
                elif line.startswith("After="):
                    after.update(line.partition("=")[2].split())
            self.assertFalse(
                wanted & after,
                f"{path.name} both installs into and orders after {sorted(wanted & after)}")

    def test_single_user_installer_adopts_data_from_the_pre_rename_layout(self):
        # An existing host keeps its owner database, registry and NAS under the
        # huou07-playground directories. The renamed installer must adopt that
        # data, and must not overwrite a newer Turtle Shell file with the old copy.
        installer = (ROOT / "deploy/install-single-user.sh").read_text()
        self.assertIn('/.local/share/huou07-playground', installer)
        self.assertIn('/.config/huou07-playground', installer)
        self.assertIn('cp -an --preserve=mode', installer)
        adopt = installer.index('Adopting data from the pre-rename layout')
        write = installer.index('Writing single-user configuration')
        units = installer.index('cat >"$UNITS/turtle-shell-helper.service"')
        self.assertLess(adopt, write)
        self.assertLess(adopt, units)

        # Positive control for the copy flags: an existing target file survives.
        with tempfile.TemporaryDirectory() as root:
            legacy = Path(root) / "legacy"
            target = Path(root) / "target"
            (legacy / "nas").mkdir(parents=True)
            target.mkdir()
            (legacy / "owner.db").write_text("old\n")
            (legacy / "nas" / "note.txt").write_text("nas\n")
            (target / "owner.db").write_text("new\n")
            subprocess.run(["cp", "-an", "--preserve=mode", f"{legacy}/.", f"{target}/"], check=True)
            self.assertEqual((target / "owner.db").read_text(), "new\n")
            self.assertEqual((target / "nas" / "note.txt").read_text(), "nas\n")

    def test_single_user_units_do_not_order_after_their_own_install_target(self):
        # turtle-shell-helper.service was WantedBy=default.target *and* After=default.target.
        # systemd then reports "Found ordering cycle" at boot and deletes the start
        # jobs of the helper, the dashboard and the OpenCode worker.
        installer = (ROOT / "deploy/install-single-user.sh").read_text()
        blocks = re.findall(
            r'cat >"\$UNITS/(?P<name>[^"]+\.service)" <<EOF\n(?P<body>.*?)\nEOF',
            installer, re.S)
        self.assertTrue(blocks, "no user unit heredocs found in the single-user installer")
        for name, body in blocks:
            wanted = {
                item.strip()
                for line in body.splitlines() if line.startswith("WantedBy=")
                for item in line.partition("=")[2].split()
            }
            after = {
                item.strip()
                for line in body.splitlines() if line.startswith("After=")
                for item in line.partition("=")[2].split()
            }
            self.assertFalse(
                wanted & after,
                f"{name} both installs into and orders after {sorted(wanted & after)}")

    def test_units_keep_the_upstream_application_names(self):
        # The service names are a debugging/documentation surface: `systemctl --user
        # status dsh` and `opencode-web` are searchable, `ts-dsh` was not. The
        # legacy ts-* names survive only where an older host is being retired.
        shipped = sorted(path.name for path in ROOT.glob("deploy/package/*.service"))
        self.assertEqual(
            shipped,
            ["dsh.service", "opencode-web.service",
             "turtle-shell-helper.service", "turtle-shell.service"])
        installer = (ROOT / "deploy/install-single-user.sh").read_text()
        written = sorted(re.findall(
            r'cat >"\$UNITS/(?P<name>[^"]+\.service)" <<EOF', installer))
        self.assertEqual(
            written,
            ["dsh.service", "opencode-web.service",
             "turtle-shell-helper.service", "turtle-shell.service"])
        # Any other shipped reference must name a file that actually exists, so a
        # rename cannot leave a lifecycle script looking for a vanished unit.
        references = set(re.findall(r'"((?:ts-|huou07-)[a-z-]+\.service)"',
                                    installer))
        self.assertTrue(references <= {
            "ts-helper.service", "ts-dsh.service", "ts-opencode.service",
            "turtle-shell-helper.service", "turtle-shell.service",
            "dsh.service", "opencode-web.service"})
        for suffix in ("", ".d"):
            for stale in ("ts-dsh.service" + suffix, "ts-opencode.service" + suffix,
                          "ts-helper.service" + suffix):
                self.assertNotIn(stale, (ROOT / "deploy/package/lifecycle.py").read_text())

    def test_installer_drives_kiri_and_never_podman(self):
        installer = (ROOT / "deploy/install-user-apps.sh").read_text()
        self.assertIn("id -u", installer)
        self.assertIn("Run this installer as root", installer)
        self.assertIn("KIRI_SOCKET=/run/kiri/docker.sock", installer)
        self.assertIn("KIRI_DOCKER=/usr/libexec/kiri/docker", installer)
        self.assertNotIn("podman", installer.lower())
        self.assertNotIn("quadlet", installer.lower())
        for pinned in ("@deepseek-ai/dsh@$DSH_VERSION", "@agentclientprotocol/codex-acp@$ACP_VERSION", "pnpm@$PNPM_VERSION", "@zaimokuza/dsh-acp-adapter@$ADAPTER_VERSION"):
            self.assertIn(pinned, installer)
        self.assertIn('as_owner "$HOME_DIR/.local/bin/opencode" auth list >/dev/null', installer)
        self.assertIn('login_status=$(as_owner "$HOME_DIR/.local/bin/codex" login status 2>&1)', installer)
        self.assertIn("npm rebuild --global --prefix", installer)
        self.assertIn("--allow-scripts=@deepseek-ai/dsh-subprocess-local,koffi,node-pty,@google/genai,protobufjs", installer)
        self.assertIn("prepare) prepare ;;", installer)
        self.assertIn("deactivate) deactivate ;;", installer)
        self.assertIn("activate) activate ;;", installer)
        self.assertIn("subprocess.Popen(command", installer)
        self.assertIn("as_owner python3", installer)
        self.assertIn("process.stdin.flush()", installer)
        self.assertIn('"JWT_SECRET=$jwt"', installer)
        self.assertIn('"API_KEY_SECRET=$api_key_secret"', installer)
        self.assertIn('"OMNIROUTE_WS_BRIDGE_SECRET=$ws_secret"', installer)
        self.assertIn('python3 "$ROOT/deploy/check-user-app-runtime.py"', installer)
        self.assertIn("systemctl start kiri-litellm-db.service kiri-omniroute-redis.service", installer)
        prepare = installer.split("prepare() {", 1)[1].split("\n}\n", 1)[0]
        self.assertNotIn("ports_free", prepare)
        self.assertNotIn("/v1/chat/completions", installer)

    def test_container_staging_uses_only_disposable_names_and_no_inference(self):
        staging = (ROOT / "deploy/check-user-app-runtime.py").read_text()
        self.assertIn('"ts-check-" + secrets.token_hex(5)', staging)
        self.assertIn("Temporary staging containers and volumes removed.", staging)
        self.assertIn("/health/readiness", staging)
        self.assertIn("/api/health", staging)
        self.assertIn("socket.SO_REUSEADDR", staging)
        self.assertIn("OmniRoute data volume did not persist across restart", staging)
        self.assertIn("/usr/libexec/kiri/docker", staging)
        self.assertNotIn("podman", staging.lower())
        self.assertNotIn("/v1/chat/completions", staging)
        self.assertNotIn("huou07-litellm-postgres", staging)
        self.assertNotIn("huou07-omniroute-redis", staging)

