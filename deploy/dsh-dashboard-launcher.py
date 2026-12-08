#!/usr/bin/env python3
"""Run DSH Web and publish its one-time URL to the existing dashboard."""

from __future__ import annotations

import os
import json
import re
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import parse_qsl, urlsplit


PORT = 3080
# DSH_URL_FILE names the handoff the dashboard reads. The default is the neutral
# path; the namespaced one is still honoured only because an upgraded host may set
# DSH_URL_FILE to it explicitly.
URL_FILE = Path(os.environ.get("DSH_URL_FILE", "/run/ts/dsh-link/url"))
TOKEN_URL = re.compile(r"^/\?token=[A-Za-z0-9_-]{32,128}$")
DSH = Path.home() / ".local/bin/dsh"
# wg0 belongs to a system unit this user-level launcher cannot order after, so a
# single sample taken before the interface exists would drop the trust entry for
# the whole lifetime of the process. Wait for it instead, and let an owner who
# knows the relay authority pin it in DSH_TRUSTED_HOST and skip the race.
TRUST_WAIT_SECONDS = float(os.environ.get("DSH_TRUST_WAIT", "60"))
TRUST_POLL_SECONDS = 0.5


class PublicationError(RuntimeError):
    """The dashboard handoff failed; never include the candidate URL."""


def interface_host(interface: str) -> str | None:
    """Read the first IPv4 address of one interface, or None if it has none."""
    try:
        result = subprocess.run(
            ["/usr/sbin/ip", "-j", "-4", "addr", "show", "dev", interface],
            check=True,
            capture_output=True,
            text=True,
            timeout=2,
        )
        for interface in json.loads(result.stdout):
            for address in interface.get("addr_info", []):
                value = address.get("local")
                if address.get("family") == "inet" and isinstance(value, str):
                    return f"{value}:{PORT}"
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    return None


def wg_trusted_host(interface: str = "wg0", timeout: float | None = None) -> str | None:
    """Trust the address of one relay interface, waiting ``timeout`` for it to appear.

    A cold standby link is passed a zero timeout, because its absence is the
    expected state rather than a race. ``None`` means the configured wait.
    """
    deadline = time.monotonic() + max(TRUST_WAIT_SECONDS if timeout is None else timeout, 0)
    while True:
        host = interface_host(interface)
        if host or time.monotonic() >= deadline:
            return host
        time.sleep(TRUST_POLL_SECONDS)


def configured_hosts() -> list[str]:
    """Read the authorities the owner pinned in ``DSH_TRUSTED_HOST``."""
    hosts: list[str] = []
    for value in os.environ.get("DSH_TRUSTED_HOST", "").replace(",", " ").split():
        if value and value not in hosts:
            hosts.append(value)
    return hosts


def trusted_hosts() -> list[str]:
    """Return every authority DSH should accept for the private dashboard."""
    trusted = configured_hosts()
    relay = wg_trusted_host()
    if relay and relay not in trusted:
        trusted.append(relay)
    elif not relay:
        print(
            f"DSH trust setup: wg0 has no address after {TRUST_WAIT_SECONDS:g}s; "
            "browser requests through the VPN relay will be refused until this "
            "service is restarted.",
            file=sys.stderr,
            flush=True,
        )
    lan = wg_trusted_host(os.environ.get("DSH_LAN_INTERFACE", "wlp0s20f3"), timeout=0)
    if lan and lan not in trusted:
        trusted.append(lan)
    return trusted


def save_url(line: str) -> None:
    if "dsh web:" not in line:
        return
    match = re.search(r"dsh web:\s+(https?://\S+)", line)
    if not match:
        raise PublicationError("DSH login-link publication failed: invalid launch URL.")
    temp = None
    try:
        url = urlsplit(match.group(1))
        query = parse_qsl(url.query, keep_blank_values=True, strict_parsing=True)
        if url.scheme != "http" or url.hostname != "127.0.0.1" or url.port != PORT or url.username or url.password:
            raise ValueError
        if url.path not in {"", "/"} or url.fragment or len(query) != 1 or query[0][0] != "token":
            raise ValueError
        value = f"/?token={query[0][1]}"
        if not TOKEN_URL.fullmatch(value):
            raise ValueError
        temp = URL_FILE.with_name(f".url-{os.getpid()}")
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o640)
        try:
            # UMask=0077 protects the rest of DSH's runtime files. This one
            # short-lived bearer URL is intentionally group-readable by the
            # existing dashboard service and by no other account.
            os.fchmod(fd, 0o640)
            os.write(fd, (value + "\n").encode())
            os.fsync(fd)
        finally:
            os.close(fd)
        os.replace(temp, URL_FILE)
        print("DSH Web login link refreshed for the private dashboard.", file=sys.stderr, flush=True)
    except (OSError, ValueError):
        raise PublicationError("DSH login-link publication failed: check handoff ownership and permissions.") from None
    finally:
        if temp is not None:
            try:
                temp.unlink(missing_ok=True)
            except OSError:
                pass


def stop_child(child: subprocess.Popen) -> None:
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def main() -> int:
    if not DSH.is_file() or not os.access(DSH, os.X_OK):
        print(f"DSH executable is missing: {DSH}", file=sys.stderr)
        return 1
    try:
        URL_FILE.unlink(missing_ok=True)
    except OSError:
        print("DSH login-link cleanup failed: check handoff ownership and permissions.", file=sys.stderr)
        return 1
    env = os.environ.copy()
    env.update({"HOME": str(Path.home()), "DSH_HOME": str(Path.home() / ".dsh")})
    argv = [str(DSH), "--profile", "web", "--no-open", "--host", "127.0.0.1", "--port", str(PORT)]
    trusted = trusted_hosts()
    for value in trusted:
        argv.extend(["--trusted-host", value])
    # Journal the accepted authorities so a missing one is visible next time
    # instead of surfacing as an unexplained "no connection" in the browser.
    print(f"DSH trusted hosts: {', '.join(trusted) or 'none'}", file=sys.stderr, flush=True)
    child = subprocess.Popen(
        argv,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=None,
        text=True,
        bufsize=1,
        env=env,
    )
    assert child.stdout is not None
    try:
        for line in child.stdout:
            save_url(line)
            # Keep startup output useful without journaling its bearer token.
            if "dsh web:" not in line:
                print(line, end="", file=sys.stderr, flush=True)
        return child.wait()
    except PublicationError as error:
        print(str(error), file=sys.stderr, flush=True)
        return 1
    finally:
        stop_child(child)
        child.stdout.close()
        try:
            URL_FILE.unlink(missing_ok=True)
        except OSError:
            print("DSH login-link cleanup failed: check handoff ownership and permissions.", file=sys.stderr)


if __name__ == "__main__":
    raise SystemExit(main())
