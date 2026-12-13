# Product implementation tracker

This is the only task tracker. Product intent lives in PRODUCT, planned design in
ARCHITECTURE, source coverage in IMPLEMENTATION and dated evidence below.
Vocabulary: planned, in progress, implemented, CI-verified, owner-accepted, blocked.
A check or source artifact never implies owner acceptance.

## Fill the Machine panel and stop clipping its values, 2026-12-07 — implemented, released

The owner reported that the Machine card on Home was mostly empty and that its
values were cut off. Both measured true at 1440 px: the card was as tall as Memory
beside it while its content stopped two thirds of the way down, and five of the six
values were ellipsized to about 89 px because two columns halved the available
width.

At desktop widths the list is now one column: it fills the height the panel already
reserves and gives every value the full card width, so clipped values went from 5
to 0 at 1920, 1600, 1440, 1366 and 1280 px. Between 820 and 1100 px the detail
area collapses to one full-width column and the card is widest, so two lists fit
there; the CPU model, the only fact longer than half that width, wraps rather than
clipping. Between 701 and 819 px there is no spare height for that extra line, so
the band keeps its previous geometry and the model's ellipsis instead of pushing
the page past one screen.

The investigation also found a defect that predates this slice: five orphan
selector lines in the 700 px block, left behind when the shortcut row was removed
in `defed242`. CSS joins a selector with no declaration block to the next one, so
they formed a chain requiring five nested `#page-home` elements and could never
match, which silently disabled the phone density rules beneath them — measured as
`font-size: 12px` where the rule states `10px`. With the chain gone those rules
apply, and a `nth-child(n+7)` rule written for eight facts became dead code and was
removed.

The first attempt to publish this as v0.3.18 stopped at the package gate: the
RustSec database had picked up two advisories against the pinned `serde_json`
1.0.154 — RUSTSEC-2026-0649 (RawValue from a Map skips validation) and
RUSTSEC-2026-0650 (Value from untrusted input can overflow the stack). Both are
reachable here, since this server parses request bodies and helper replies as
`Value`. 1.0.157 fixes both, so `Cargo.lock` moved to it; the v0.3.18 tag was left
unpublished, because deleting a tag is blocked by the safety net, and the release
went out as **v0.3.19** instead.

Published as v0.3.19 and deployed to the host's user-level install at
`~/.local/lib/turtle-shell/releases/20261207164413`. Both units restart onto it:
the dashboard and `turtle-shell-helper.service`, the second deliberately, because
it is a long-lived process that otherwise keeps the previous binary.

## Retire the two namespaced services, 2026-12-06 — implemented, applied

The owner asked for the two names the previous slice left alone to be renamed and
for the host to keep working afterwards. Investigation first corrected both
premises:

- `huou07-dsh-link` was already **inert on this host**: no such group, no such
  directory, and DSH takes its login link from
  `DSH_URL_FILE=/home/huou07/.local/share/turtle-shell/run/dsh-url`. The rename is
  therefore hygiene, and it cannot break DSH because nothing reads it.
- `huou07-wg-endpoint.service` is **not** the DDNS updater. It rewrites the
  endpoint `wg-easy.db` bakes into client configs. The unit that republishes the
  IPv6 address after a power cut is `huou07-ddns.timer`, which keeps its name.

Done: `huou07-wg-endpoint.service` → `ts-wg-endpoint.service` (drop-in follows),
`/usr/local/libexec/huou07-net` → `ts-net`, `huou07-dsh-link` →
`/run/ts/dsh-link` with group `ts-dsh-link`, and the launcher default plus the
rollback quarantine moved with them. The installed boot-check copy was refreshed
so it probes the new unit name.

A real defect was fixed before any rename: `wg_endpoint.py` defaulted the endpoint
to `vpn.example.com`, so a unit whose `EnvironmentFile` was absent would write
that placeholder into the live database and every regenerated client config would
dial a name that does not resolve. The read-back check could not catch it because
it only compares the database with the value just written. `--apply` now refuses
when `WG_ENDPOINT_HOST` is unset, with a unit test.

Deliberately not renamed, each for a stated reason: `/var/lib/huou07-wg-easy` (the
container mounts it as `/etc/wireguard`; renaming is a container change),
`kiri-wg-easy.service` (container identity), `huou07-ddns.timer` and
`huou07-wg-easy-status` (a rename would orphan live state).

Verified after the switch: `ts-wg-endpoint.service` enabled and active with
`status=0/SUCCESS` and `result=unchanged`; a restart of `kiri-wg-easy.service`
recreated wg0 and the endpoint read back unchanged with the DDNS record intact;
peer `IrzOwQF…` re-handshook and transferred bytes within two minutes; over the
tunnel `10.8.0.1:8765` returned 200, `:4000` 200 and `:3080` a token redirect;
`make check` exit 0 (140 Python, 63 Rust) and the framework gate OK.

## Install card removal, owner-agnostic code and publication of 0.3.17, 2026-12-05 — implemented, released

Two owner follow-ups after 0.3.16. First, the Settings `Install` card was slop:
it carried a paragraph and a button that only appeared after
`beforeinstallprompt`, which Chromium fires once per install, so the everyday
state was a card explaining why it could not help. The row, its handler and the
`preventDefault` that suppressed the browser's own prompt are gone, leaving the
browser menu as the install route.

Second, shipped code no longer names one installation's login. `owner_account()`
resolves `TS_OWNER` or the effective uid through NSS and `current_home()` does the
same for `HOME`, replacing four literal fallbacks in `helper.rs`, `paths.rs` and
`api.rs`. Unit-name derivation, the WireGuard probe and `web/app.py` take their
owner prefix from `TS_OWNER`; the systemd placeholder is `my-app.service`.
`deploy/` was left alone in that slice; it was renamed in the follow-up below.

CI then caught a real regression in that cleanup. `TS_OWNER` names the sign-in
account, but the filer that reads Storage needs the account that owns the files;
one literal had satisfied both until it was replaced, and the native fixture —
which signs in as a throwaway account while Storage belongs to a group-bearing
owner — failed `Storage preserves actual owner supplementary-group rights`.
`filer_account()` now resolves `TS_FILER_OWNER`, then `TS_OWNER`, then the process
account, refuses a root fallback (the packaged helper starts as root and would
otherwise read every file as root), and `resolve_filer()` is unit-tested for all
three cases. The packaged `dashboard.env` states both identities.

Published as v0.3.17 and deployed to the host's user-level install at
`~/.local/lib/turtle-shell/releases/20261205195159`; the shipped binary hash is
unchanged from 0.3.16 apart from these Rust edits, and the shell moved to
`sw.js` `ts-shell-v6`.

## UI slop removal and publication of 0.3.16, 2026-12-05 — implemented, released

The owner asked for a sweep of `web/static` that removes redundant text,
decorative copy and duplicated figures without losing a control or a real
operational metric, then re-runs the existing tests so no selector or browser
journey breaks. Scope was copy and structure, not a redesign.

Removed: the page footer (it repeated `#connection-label` and the nav's
Settings link), the `#toast` node and its `.toast` rules (no script wrote to
either), the "Platforms / Coming soon" Settings row, the never-written
`File manager` integration indicator, every `panel-caption` that restated its
own heading, and the Machine-panel rows for swap, CPU package power and fans,
which each repeated a figure already on a Home card or in the Memory panel.
The nav's Network and Settings items shared the `⚙` glyph; they are now `⇅`
and `⛭`. `app.js` no longer writes the removed nodes; its power/fan branches
keep the same state machine. `product.js` shortens sign-in, preview, file
operation, discovery, VPN setup and login-export copy to one clause each while
keeping the constraints that matter (no preview for active documents, nothing
overwritten, 12-byte minimum, explicit replacement confirmation).
`sw.js` moved to `ts-shell-v4`, which is required: the shell is cached, so a
deployed client would otherwise run new HTML against the old scripts.

Two assertions were kept rather than shortened, because a contract pins them:
`#page-network` must still contain "map the router's chosen external UDP port
to the server listener shown above" and "This status cannot verify the router
mapping." (`tests/e2e/dashboard.spec.mjs:111-112`), and the Services heading
must still contain "start or stop in Applications" (`:120`). `tests/e2e/product.spec.mjs`
was updated only where an assertion quoted copy that changed.

Verification: `make check` exit 0 (139 Python tests, `cargo fmt --check`, clippy
`-D warnings`, 62 Rust tests); `tools/acceptance.sh` PROJECT_ACCEPTANCE=PASS with
the Python browser lane (34 passed), the Rust browser lane (39 passed) and the
performance budget PASS. Lesson paid for twice: this shell exports
`STATIC_DIR=$HOME/.local/lib/turtle-shell/current/web/static`, so the Rust lane
serves the *deployed* bundle unless `STATIC_DIR` is unset, and text assertions
then fail against stale copy.

Publication: PR #25 squash-merged as `010b1657`, tag `v0.3.16`, Release run
`47512109185` green through `gates`, `package` and `publish`.
`turtle-shell_0.3.16_amd64.deb` is 4 142 218 B and was published with its
`.sha256`, SBOM, licence bundle, `report.json`, `SOURCE.txt` and `ts-install.sh`;
the downloaded archive verifies against its checksum, carries 29 `web/static`
entries, contains `sw.js` with `ts-shell-v4` and no `id="toast"`.

Host install: the owner runs the user-level install, not the `.deb`
(`/opt/turtle-shell` is absent and no `turtle-shell` package is installed), so
the release was staged at `~/.local/lib/turtle-shell/releases/20261205180039`
with `current` repointed and `turtle-shell.service` restarted. The binary is
byte-identical to the LAN release (`sha256
832efc8c1848c00ba541447d6bb0f448cefdbb11a8a97a49c899f8bd407846f4`) because every
change in this release is a `web/static` asset. Live after deploy: `/api/health`
`{"ok":true}`, the served `app.js` carries the new empty-state marker, `sw.js`
answers `ts-shell-v4`, all nine routes render with no page error and no
horizontal overflow at 1280 and 390 px, and the removed copy is absent from the
served HTML.

## Switching LAN sharing off really closes the port, 2026-12-05 — implemented

Owner report: after turning `Share on LAN` off, `http://192.168.1.8:8766/` was
still reported reachable on the LAN. Measured first, on the live host: no socket
listened on 8766, no `ufw` rule for it remained, `lan.json` said
`{"enabled":false}`, and the only trace was `[UFW BLOCK] … DPT=8766` from the
phone at `192.168.1.2` — the attempts arrived and were dropped. Replaying the
service journal showed the switch had been turned **on** at 11:50:20 and 11:51:31
and off 17–26 s later, which is the window in which the port was genuinely open.

Two defects made that window possible, both in `crates/server/src/lan.rs`:

| Defect | Line before the fix | Effect |
|---|---|---|
| Address lookup gated the whole switch | `let address = lan_address().ok_or(…)?;` as the first statement of `set()` | turning off failed with `400` whenever the default route was momentarily unusable, and `stop()` was never reached — the port stayed open and `restore()` reopened it at the next boot |
| `stop()` was a flag before a join | `write_preferences(false, &address)?;` then `stop(); RUNNING.store(false)` | if the preference write failed the listener thread kept accepting, and the UI was told sharing was off |

Now, in the same file: `stop()` clears the flag, **joins** the accept thread (the
listener binding is a local, so its drop is the close), waits for `BOUND` to go
false, and shuts down every forwarded socket in the connection registry;
`turn_off()` runs `stop()` first and needs no address; `close_firewall()` reads
`ufw status numbered`, deletes every `8766/tcp … ALLOW` rule whatever subnet it
names, and re-reads to confirm none survived; `restore()` reconciles an
`enabled:false` preference by sweeping instead of trusting it, and with sharing
on it opens the rule off the startup path only once the socket is bound;
`turn_on()` waits up to 5 s for the bind and undoes the preference when it
cannot bind.

Verification: `make check` exit 0 (139 Python, 62 Rust, clippy and fmt clean),
`npm run test:e2e` 34 passed. New Rust contracts:
`lan::tests::stopping_sharing_releases_the_port_before_it_returns`,
`lan::tests::closing_does_not_need_a_lan_address`,
`lan::tests::stopping_sharing_ends_the_connections_it_was_forwarding`,
`lan::tests::every_lan_rule_is_found_whatever_subnet_it_was_written_for`. They
assert with a fresh `TcpListener::bind` rather than a refused connect (a connect
can be refused while an old listening socket is still in the kernel), and they
bind a free port through the test-only `TEST_PORT` override instead of `8766`,
because the first version of the contract failed on CI where the address under
test was not local to the runner. 25 consecutive full-suite runs on this host
passed.
Live probe against an isolated server on port 8898 with a real owner session:
turning off returned 200 with no listener left, a stale `10.9.0.0/24` rule was
removed along with the real one, an in-flight LAN download was dropped in
0.5 s, two consecutive offs both returned 200, and with an **immutable**
`lan.json` the switch still closed the port while reporting only the preference
error. Merged as `e85150a4` (PR #23) with every CI job green, including the
package lifecycle and release gate, and deployed to
`~/.local/lib/turtle-shell/releases/20261205123404`; the installed binary is
byte-identical to the one built from the merged commit (`sha256 832efc8c…46f4`).

## Apps and Home answer on the first poll, 2026-12-05 — implemented

The owner reported that Apps and Home took seconds to show data after sign-in,
and asked for one immediate update on entering a page with the existing 5 s
cadence afterwards, plus less CPU, RAM and SSD work on the host and less mobile
data on the client.

Measured before the change, against an isolated server and a real session:

| Symptom | Cause | Now |
|---|---|---|
| `/api/apps` 3.7–4.9 s cold, once a minute | one `systemctl cat` spawn per unit over 279 units | 50–70 ms; unit files and ports are read directly |
| `/api/apps` 10–20 `systemctl` spawns per 15 s poll | `unit_state` spawned twice per app | two batched `systemctl show` calls, one per scope |
| CPU% and network rate `—` for ~5.3 s after sign-in | `cpu_usage` returned `None` with no prior sample | a first request measures a 120 ms window |
| every app icon re-downloaded every 15 s | icons fetched per render, response forced to `no-store` | one blob per app name, reused for 5 minutes |

Deployed to `~/.local/lib/turtle-shell/releases/20261205034852` (`current`
repointed, `turtle-shell.service` restarted, `/api/health` `{"ok":true}`, the
served `app.js` carries the icon cache and `sw.js` reports `ts-shell-v3` so a
phone that cached the previous script refetches the shell). The immediate
refresh the owner asked for already existed — a route change calls `refresh()`,
`refreshOperations()` and `refreshVpn()` before starting the interval — so the
work was making that first answer complete rather than adding a trigger.


## Phone keyboard docks the terminal, 2026-12-04 — implemented and deployed

The owner reported twice that the on-screen keyboard still covered the terminal's
support key row after the first fix, and asked for the behaviour this DSH page
has: the bottom of the interface rises with the keyboard instead of staying put.

Two real defects, found by checking the *deployed* bundle rather than the
repository:

1. **The fix was never deployed.** `turtle-shell.service` on port 8765 serves
   `STATIC_DIR=$HOME/.local/lib/turtle-shell/current/web/static`, a release
   snapshot, so `curl http://127.0.0.1:8765/terminal.js | grep -c keyboard-open`
   answered `0` while the repo had the code. The browser contract ran against
   `web/app.py`, which serves the repository, so it passed while the phone did
   not. The release is now `releases/20261204130727` with `current` repointed.
2. **`interactive-widget=resizes-content` broke the detector.** Chrome shrinks
   `innerHeight` together with the keyboard, so `window.innerHeight - visualViewport.height`
   is ~0 in exactly the case the check was written for. The resting height is now
   remembered from the last unfocused measurement.

The shell itself is docked (`web/static/terminal.js`, `web/static/product.css`):
while the terminal's textarea has focus and the visible area has lost more than
`KEYBOARD_MIN = 120` px, `.terminal-shell.docked` becomes `position:fixed`
between `--ts-dock-top` (visual viewport `offsetTop`) and `--ts-dock-h` (its
`height`), `html.docked-active` stops the page scrolling so the dock cannot drift
off the keyboard edge, and the key row — the shell's last child — lands on it.
Undocking removes the class, so the page returns unchanged. The service worker
cache moved to `ts-shell-v2`: `terminal.js` is cached on first use and is not in
the precache list, so a stale copy would otherwise survive the deploy.

Verification: `make check` exit 0 (139 Python tests, `cargo fmt --check`, clippy
`-D warnings`, 58 Rust tests) and `npm run test:e2e` 33 passed, including the
extended contract at `tests/e2e/ux.spec.mjs:587`: 390×844, `visualViewport.height`
and `innerHeight` both stubbed to 480 (the Chrome case), asserting the shell is
`fixed`, starts at 0, is exactly `480` px tall, ends the key row within 24 px of
the keyboard, keeps more than eight terminal rows, and undocks on blur. Live
after deploy: `8765` serves `terminal.js` containing `docked` (7 matches),
`product.css` (3), `sw.js` `ts-shell-v2`, `--ts-dock-h` resolves to the viewport
height at 390×844, and `/api/health` returns `{"ok":true}`. Not verified on the
owner's physical phone — the stub is a browser-level reproduction, not a device.

## Publication of 0.3.15, 2026-12-04

`v0.3.15` publishes the terminal docking and the packaging gate that keeps the
UI inside the `.deb`.

The tag is on merge commit `0f2961d0` (PR #20, branch
`release/terminal-docking-0.3.15`); all sixteen checks passed on the branch and
Release run `47366930154` succeeded through `gates`, `package` and `publish`.
`turtle-shell_0.3.15_amd64.deb` is 4 126 066 B, SHA-256
`cd12ea53f6b430115ab4dae58053d6cca64f358c1606d4d1358ec08a0cd51d31`, and was
published with its `.sha256`, SBOM, licence bundle, `report.json`, `SOURCE.txt`
and `ts-install.sh`; the package is built twice under `SOURCE_DATE_EPOCH` and
the hashes compared, Lintian passes with `--fail-on error`.

The owner asked for the release with one addition: from now on the `.deb` must
ship the interface too. Checked rather than assumed — the already-published
`turtle-shell_0.3.14_amd64.deb` contained all 29 `web/static` entries
(`index.html`, `terminal.js`, `product.css`, `sw.js` and the vendored xterm
included), so the behaviour already held; what did not exist was any check of it.
`tests/package-lifecycle.sh` now asserts eleven UI files inside the built
archive (`dpkg-deb --fsys-tarfile | tar -tf`) and in the installed disposable
root, plus `STATIC_DIR=/opt/turtle-shell/current/web/static` in the packaged
`dashboard.env`. Negative-tested by rebuilding the 0.3.14 archive with
`web/static/vendor` deleted: the gate rejects it. Downloaded 0.3.15 and verified
the same way — 29 UI entries, `terminal.js` with the dock, `sw.js`
`ts-shell-v2`, `STATIC_DIR` pointing at the bundled UI.

## Security audit and remediation, 2026-11-24 — implemented

Owner-authorized scope (this is the active task): an evidence-based security audit
of Turtle Shell and the Debian host, then a remediation phase. The audit report was
delivered 2026-11-24 (0 Critical, 2 High, 5 Medium, 8 Low). Remediation items:

1. **ufw rate limits — implemented.** `ufw limit` now guards the two
   peer-facing admin ports and owner SSH:
   `10.8.0.1 9090/tcp LIMIT IN 10.8.0.0/24` (cockpit),
   `10.8.0.1 51821/tcp LIMIT IN 10.8.0.0/24` (wg-easy), plus `22/tcp` LIMIT on
   `192.168.1.0/24`, `wg0` and `tailscale0` (v6 mirrors on wg0/tailscale0).
   Debian's ufw enforces `limit rate 3/minute burst 5` per source — not the
   6-per-30s the owner assumed. Not empirically exercised: traffic to `10.8.0.1`
   from the host itself bypasses the INPUT chain, so a second peer is needed.
2. **Worker/agent-isolation code deleted — implemented.** `crates/server/src/broker.rs`,
   `crates/server/src/worker_setup.rs`, the `ts-server request|redeem` CLI,
   `/api/setup/workers*`, `/api/control/{apply,rollback,approve}`, the ACL half of
   `crates/server/src/sandbox.rs`, the Permissions rule editor and approvals UI,
   `deploy/harness-workers/`, `deploy/package/workers.py`, and the worker tests.
   Docs were rewritten to remove isolation claims. Superseded 2026-12-01: the
   launcher and the remaining `/api/control/*` surface were removed too.
3. **Owner sudo policy — declined by the owner, reverted.** The audit had
   planned to replace `/etc/sudoers.d/an3-codex-huou07`
   (`huou07 ALL=(ALL:ALL) NOPASSWD: ALL`) with narrow password-required rules.
   The owner declined: this host exists so unattended agents can administer it,
   and a password prompt removes that ability. The stanza was removed on
   2026-11-24 and restored from backup the same day at the owner's request.
   `deploy/install-single-user.sh` keeps the `sudo -v` change, so the installer
   works under either policy. Treat the standing `NOPASSWD: ALL` as accepted
   residual risk, not an open finding. The remaining unprivileged root path is
   the `docker` group on a `docker.service` socket — see item 6.
4. **Container runtime migration — implemented, Kiri only.** The owner confirmed
   Kiri (`libracoder/kiri`, v0.2.2, full `kiri_0.2.2_amd64.deb`, SHA-256 checked
   against the published `SHA256SUMS`) and asked for BOTH runtimes to be replaced
   (`m01932`). Every workload now runs under `kiri.service`
   (socket `/run/kiri/docker.sock`, group `kiri`):
   `huou07-litellm-db`, `huou07-litellm-proxy`, `huou07-omniroute`,
   `huou07-omniroute-redis`, `huou07-wg-easy`, `lan-arcade-dashboard`,
   `lan-arcade-adguardhome`, `an3-rust-shadow-staging-gateway-1`,
   `an3-rust-shadow-staging-redis-1`. On 2026-11-25 the owner asked for Kiri to
   be the only runtime (`m04142`), so `docker.service`, `docker.socket` and the
   rootless per-user `docker.service` were stopped and disabled, the rootless
   podman quadlets moved to
   `~/.config/containers/systemd.disabled-by-kiri-migration-20261124/`, and the
   repo's `deploy/user/` Quadlet sources were deleted. Podman volumes under
   `~/.local/share/containers/storage/volumes/` and `/var/lib/docker` are kept
   as rollback data only; nothing reads them.
   Kiri operational notes that cost the most time:
   - `docker run` must be `-d` inside `Type=oneshot`, otherwise the unit blocks
     until `start operation timed out`.
   - Kiri has no user-namespace mode (`--userns=private|auto|keep-id` →
     `docker: --userns: invalid USER mode`), so a container with no `--user` runs
     as host uid 0. Every migrated unit therefore passes `--user 1000:1000`.
   - Kiri installs NO iptables rules and no MASQUERADE. With ufw
     `-P FORWARD DROP`, bridge containers have no egress. Every workload uses
     `--network host` to avoid this; host networking also means the app must bind
     loopback, because `ts-server` owns `10.8.0.1:<port>` for each relay.
   - `diegosouzapw/omniroute` ignores `API_HOST` and binds `HOSTNAME`; the bind
     address is `OMNIROUTE_HOSTNAME` (`build/runtime-env.mjs` sets
     `HOSTNAME: env.OMNIROUTE_HOSTNAME || "0.0.0.0"`).
   - Kiri binds a per-bridge DNS listener on each network gateway; with AdGuard on
     `*:53` any extra bridge network fails with
     `dns bind: Address in use (os error 98)`.
5. **TLS in front of VPN-facing services — implemented, then reverted.** A
   Caddy terminator with an internal CA published all nine tunnel ports on
   `10.8.0.1` with `tls internal`; `TS_HTTPS=true` gave the session cookie
   `Secure`, and wg-easy dropped `INSECURE=true`. It worked, and it locked the
   owner out: the CA root was trusted on the host only, so every other device
   showed a certificate warning while plain HTTP returned 400 on all nine
   ports. Removed the same day — Caddy purged, its CA deleted from the trust
   store, `TS_HTTPS` unset, `INSECURE=true` restored, all nine relays bound as
   plain HTTP again. Rationale and residual risk are in `docs/SECURITY.md`
   ("Transport"): WireGuard already encrypts the tunnel, and a terminator only
   moves the trust problem onto every client device.

6. **`docker` group membership — closed 2026-11-25.** `huou07` is no longer
   in `docker(987)`; `getent group docker` now lists no members. `docker.service`
   and `docker.socket` are stopped and disabled, and the rootless per-user
   `docker.service` is disabled too. The four workloads that used Docker
   (`lan-arcade-dashboard`, `lan-arcade-adguardhome`, the two
   `an3-rust-shadow-staging-*` containers) all run under Kiri with
   `restart=unless-stopped`, and only Kiri's own `kiri.service` starts
   containers. The owner keeps `sudo` authority from `/etc/sudoers:50
   %sudo ALL=(ALL:ALL) ALL` plus the intentional NOPASSWD stanza, so removing the
   docker group took away a second, unlogged root path without reducing
   capability.

7. **One runtime: Kiri only — implemented, 2026-11-25.** Owner scope
   (`m04142`): stop using Docker and Podman entirely, and make the repo and the
   install scripts match the host.
   - Every `deploy/kiri/*.service` now calls `/usr/libexec/kiri/docker` instead of
     `/usr/bin/docker`. This is what makes a future Docker purge safe: `/usr/bin/docker`
     is a real file owned by `docker-ce-cli`, so removing that package would have
     deleted the binary all five units depend on. Kiri's wrapper sets
     `DOCKER_HOST=unix:///run/kiri/docker.sock` itself when neither `DOCKER_HOST`
     nor `DOCKER_CONTEXT` is set.
   - `deploy/install-user-apps.sh` was rewritten from 482 lines of rootless-Podman
     Quadlet handling to a root installer that drives Kiri and drops to `huou07`
     through `runuser` for owner files. It has to run as root because Kiri's socket
     is `root:kiri` and the owner is deliberately not in that group — membership
     grants root-equivalent container control, exactly like the retired `docker`
     group. Actions are unchanged: `prepare`, `activate`, `status`, `deactivate`.
   - `deploy/check-user-app-runtime.py` was rewritten for Kiri: no pod mode, so
     every staging container uses `--network host` on a private port
     (PostgreSQL 15432, Redis 16389, LiteLLM 14000, OmniRoute 22128/22129/22132),
     and it verifies PostgreSQL, Redis and the OmniRoute data volume survive a
     restart. Verified green on this host.
   - Deleted as podman-era: `deploy/user/` (all ten Quadlet and unit sources),
     `deploy/admin/clean-Turtle Shell-apps.py` (the 2026-10-15 one-time cutover, which
     `docs/CLEAN-REINSTALL.md` already says not to run),
     `deploy/check-rootless-sandbox.sh`, `deploy/reset-owner-apps.py`,
     `deploy/install-fresh-owner-clis.py`, `deploy/harness-workers/`. The two live
     user units are now tracked at `deploy/units/{dsh,opencode-web}.service`.
   - `tools/security-audit.py` was retired on 2026-12-01 together with the
     detection and policy surfaces it inspected. Historical note: it audited the
     real unit names (`turtle-shell-helper.service`, `dsh.service`,
     `opencode-web.service`, plus the six `kiri-*` units) and the Kiri socket.
   - **Packages purged 2026-11-25.** Owner scope (`m04502`): remove the old
     runtime packages, the old data and the backup. `apt-get purge` removed
     `docker-ce`, `docker-ce-cli`, `containerd.io`, `docker-buildx-plugin`,
     `docker-compose-plugin`, `docker-ce-rootless-extras`, `podman`, `buildah`
     (607 MB), then `apt-get autoremove` took their leaves. `passt`,
     `slirp4netns` and `libslirp0` were checked first: `passt` and `libslirp0`
     stay because `qemu-system-x86` and `libvirt-daemon-driver-qemu` need them;
     `slirp4netns` had no remaining reverse dependency and went with the rest.
     `virsh version` still reports QEMU 10.0.13 afterwards.
   - **`/usr/bin/docker` no longer exists, and nothing needs it.** The
     `kiri.postinst` alternative is only created when the slot is free, and the
     purge of `docker-ce-cli` left it empty, so `/usr/bin/docker` is simply
     absent (`update-alternatives: error: no alternatives for docker`). All five
     `kiri-*.service` units were restarted afterwards and came back green, which
     is the point of having moved them to `/usr/libexec/kiri/docker` first.
   - Removed old runtime data: `/var/lib/docker` (1.4 GB, 18 volumes, 14 of them
     `homeserver_*` leftovers), `/var/lib/containers` (221 MB),
     `~/.local/share/containers` (3.7 GB of rootless-Podman storage whose three
     volumes were only rollback copies of data live in `/var/lib/kiri-apps`),
     plus `/etc/docker`, `/etc/containers` and the archived Quadlet directory.
     Verified first that no Kiri container, systemd unit or dpkg package
     referenced any of those paths.
   - **Group `docker` (gid 987) deleted.** It had no members and owned no files
     on the whole filesystem (`find / -xdev -gid 987` → 0 hits). `kiri` (gid 985)
     stays, because it owns the Kiri socket.
   - **Pre-migration backups deleted** at the owner's direction:
     `~/.local/share/turtle-shell/root-backup.tar.gz` (152 MB, 1430 entries,
     the 2026-11-02 cutover snapshot) and the four `backups/` directories.
     Recorded before deleting: that tarball was the only remaining copy of
     `/etc/turtle-shell/opencode-proxy.env`, `native-network.env`,
     `wg-private-web-access.ports` and `opencode-web.unit.sha256`. No live unit,
     installer or test referenced any of them, and the OpenCode app-login handoff
     on 14096 works without them (it answers 401 on app auth alone). Losing them
     means those historical settings can no longer be recovered — a documented
     decision, not an accident.
   - Nine superseded release directories under
     `~/.local/lib/turtle-shell/releases/` were removed, leaving only the
     running `20261125-012503`.

## Quality-system reconciliation and documentation gate — implemented, 2026-10-17

Source: branch `codex/h07p-product`, parent `c0ce1bf91d1f6626cc13cfefa457024c9e19c8ca` (this record is committed with
the work). Gate result: `bash tools/acceptance.sh --full` -> `PROJECT_ACCEPTANCE=PASS`
(`make check` 131 tests, `cargo fmt --check`, `cargo clippy --workspace
--all-targets -D warnings`, workspace tests, release build).

Done in this task, with evidence:

1. **Reconciled with `origin/codex/h07p-product`.** The checkout was nine commits
   behind with two local reorganization commits and eight uncommitted files. The
   merge is conflict-free (local and upstream changes touch disjoint paths). The
   uncommitted edits were resolved per file: `helper.rs` and `ROADMAP.md` were
   strictly superseded; `IMPLEMENTATION.md`, `SECURITY.md`,
   `IMPLEMENT-TS.md` and the credential-guard spec were **byte-identical** to
   upstream (verified by sha256 before discarding); `.gitignore` was kept;
   `deploy/package/dashboard.env` is owner-only and untouched. Applied with
   plumbing because this uid cannot unlink huou07-owned files in the sticky
   `deploy/package` directory; those three files were written in place and
   content-verified. The tree now passes the Clippy gate that previously failed
   at five sites in `helper.rs`.
2. **Authority chain visible.** Every `docs/**/*.md` is indexed in
   `docs/README.md` with a `Current`/`Historical` marker, and
   `tools/check-framework.py` fails on an unindexed document or an unmarked entry
   (verified with negative controls). `docs/prompts/UPGRADE-TS.md` is committed
   and marked Historical.
3. **Contradictions collapsed.** `IMPLEMENTATION.md` no longer carries tables
   claiming Permissions/Auto Detect/NAS are absent; `SECURITY.md` named the
   two arrangements (ordinary-user vs managed worker) up front — since 2026-11-24
   only single-user exists; `ORDINARY-USER-REINSTALL.md` is Historical
   with a do-not-rerun banner.
4. **Real gates automatic.** New CI jobs `package-lifecycle` (release audit,
   `tests/package` unit tests, `tests/package-lifecycle.sh` install/upgrade/
   rollback/remove/purge, two compared `build-deb.sh` builds, Lintian),
   `native-isolation` (`product.py` and `files.py` as root with synthetic
   identities; `broker.py` and `workers.py` were deleted on 2026-11-24 and
   `guard.py` on 2026-12-01) and
   `secret-scan` (pinned Gitleaks 8.30.1, checksum verified, change-set scoped,
   redacted). Whole-tree secret scanning is not used because it reports 229
   findings dominated by the local lab cache.
5. **Test reachability.** `tests/package` is importable, so `make check` now runs
   131 tests instead of 113. The Rust browser lane was measured against
   `dashboard.spec.mjs`: 34 passed, 1 failed at `#sidebar [data-route="system"]`,
   so that lane is not claimed and `VALIDATION.md` states Rust dashboard journeys
   are UNVERIFIED.
6. **Lies deleted.** `.delivery/{ledger,gui-ledger}.json` (tracked, embedding
   `/Users/meomeo`) are removed; `docs/SKILLS.md`, `docs/STATUS.md` and
   `docs/PERFORMANCE.md` moved to `docs/history/` with banners.

Not done, with the next action named:

- **Tracker split (prompt item 6).** `ROADMAP.md` still mixes the 2026-10-15/16/17
  eras and OR/VCE/Flutter work; the dated and cross-project sections have not yet
  moved to `docs/evidence/`. This section is prepended so current state is read
  first, but the split itself is outstanding.
- **One version source and tracing (prompt item 7).** `Cargo.toml` is still 0.1.0
  while the package is 0.3.x, and no `tracing` crate is wired, so a deployed
  failure still cannot be diagnosed from structured evidence.
- **Hosted CI execution.** The three new jobs parse as YAML and their command
  sequences were rehearsed locally or executed in the disposable guest, but no
  hosted runner has executed them yet; hosted coverage is UNVERIFIED.
- **Runtime note.** `dpkg -l turtle-shell` reports 0.3.9 on this host; the
  2026-10-17 section below still narrates the 0.3.7 hotfix era and awaits item 6.

## System-wide permissions, worker tool recovery and live Debian acceptance — historical, 2026-10-17 (superseded 2026-11-24)

The owner authorizes this task to restore/update the missing project tools/docs,
build and deploy Turtle Shell on the real Debian host, use Turtle Shell's own GUI to reset ACLs
from the saved pre-worker snapshot, detect/create/repair workers and set policy,
then verify the real journeys without a VM. Preserve all project data. Worker
workspaces and permission targets must accept canonical absolute paths anywhere on
the host. Recursive Allow must keep default private stores, detected credentials
and explicit Blocks denied; explicit Blocks win. An exact credential exception
requires a warning acknowledgement and a second Apply. The actual GitHub credential
is authorized for one selected worker solely to test push access. Do not inspect,
log or display its contents; other credentials remain unauthorized.

Source changes currently add system-wide target/workspace validation, broad-home
privacy filtering, exact-file private exceptions, block-last ACL ordering, a
two-step impact challenge, arbitrary-file/directory scans, arbitrary Guard watch
roots, and a GUI ACL reset that uses the existing root-owned snapshot while
preserving bytes. They also address shared runtime read-only ACLs, the DSH Git
config scrubber issue and traversal for exact private-file exceptions.

At the start of this delivery, the active real-Debian release was
`/opt/turtle-shell/releases/0.3.7-acl-inherit-fix/bin/ts-server`, SHA-256
`90626d3d4ee21d02f36bd2ed58fa61c10e4cce769931094e338894c96b901d3a`. Both
Turtle Shell and helper services were active and `/api/health` returned
`{"ok":true}`. That direct Rust hotfix build passed 46 host Rust tests, locked
offline release build and `cargo fmt --all -- --check` with Rust 1.98.0. The ACL
fix only adds default entries for recursive directory rules; nonrecursive rules
leave existing defaults alone.

Turtle Shell **0.3.8** is now published from tag [`v0.3.8`](https://github.com/huou07/huou07-playground/releases/tag/v0.3.8),
source `78ecb43b8126e67861fa56bf633551a318c5f1c6`. Exact-tag GitHub Actions
[release run 38999148525](https://github.com/huou07/huou07-playground/actions/runs/38999148525)
passed framework/legacy gates, pinned Rust format/Clippy/tests/release/HTTP smoke,
both 34-test browser lanes, fresh dependency audit, package lifecycle tests,
Lintian and two identical package builds on Ubuntu 24.04. The public amd64 `.deb`
SHA-256 is `bfc2bb4068c09050e21c98752f7be4257639596ea397bfdf597364aab767fbd7`;
the downloaded release checksum was verified. The workflow's lifecycle fixture
uses an isolated synthetic dpkg root, not a full Debian systemd VM install. The
0.3.8 package has not been deployed to the real Debian host.

GUI ACL reset, harness detection, worker repair and the first policy reapply were
done through Turtle Shell at **Desired revision 17 · Enforced revision 17**. The
owner reviewed the warnings and confirmed Apply a second time. A later GUI
workspace update set `opencode-worker` to `/home/huou07/Projects/VCE`; the current
policy is **Desired revision 18 · Enforced revision 18**. The enforced rules retain
broad home access with private paths and Blocks protected, exact GitHub-file read
exceptions for `dsh-worker`, writable Flutter build paths and the nonrecursive
`/home/huou07/.rustup/tmp` rule for `codex-worker`. A read-only ACL check shows
direct `-wx` access on `.rustup/tmp` but default `r-x`; the worker can read Rust
1.98.0, create/remove a temp file there and has no sudo group membership. Read-only
worker checks confirm only `dsh-worker` can read the two explicitly allowed
GitHub files; `codex-worker` and `opencode-worker` are denied both. The ACL helper
now adds default ACL entries only for recursive rules. It still skips only missing
paths when restoring old ACL snapshots and fails closed on other errors.

The user-authorized GitHub credential scan found the exact GitHub auth files;
the selected `dsh-worker` exception was set through the GUI, and its push check
succeeded without exposing credential contents. Turtle Shell changes are committed and
pushed to `codex/h07p-product` through `78ecb43`; Rustup/Flutter/Playwright/public package and browser
runtime assets were recovered from retained owner sources. The real OR preflight
then passed under `codex-worker`: Linux debug app built, the editor journey passed
in 79.1s, and minimum available RAM was 6,014,963,712 bytes. Its runner temporarily
scopes the bridge manifest to the Linux host target and restores the original
bytes. `pub get --offline --enforce-lockfile` still warns that cached content
hashes differ for many locked packages, but succeeded and left `pubspec.lock`
unchanged. This does not prove package/OS-picker acceptance or other platforms.

The VCE browser lane then passed on the real Debian host under `opencode-worker`
with Playwright CLI 0.1.22 and pinned Chromium 155.0.8059.12 in 12.25s. Its saved
evidence records source `0c3c9d882133c7afea6f5324748ba472882e0f55`, three viewport
screenshots and no browser errors. This uses an existing managed worker; there is
no dedicated `vce-web` profile. VCE native stays intentionally disabled and no
native journey was run.

Tool recovery finding: current AEH capability sources remain under
`/home/huou07/AEH/ops/product-verification/` and their listed source checksums
match. The deployed capability bundle/services and `agents-worker` identity were
intentionally retired; do not reinstall them as an Turtle Shell substitute. Legacy paths
and install instructions are now marked retired in AEH. Flutter 3.47.7/Dart
3.13.5, Rust 1.98.0, Playwright CLI 0.1.22, public Dart packages and Chromium
cache were restored from the retained owner backup into shared owner-home paths.
AEH, OR and VCE docs now point to those locations.

## GUI setup and discovery amendment, 2026-10-16 — historical, Dell package-verified (worker parts superseded 2026-11-24)

The owner requests scoped filename search in NAS/Storage; beginner onboarding;
GUI harness detection and managed worker create/edit/disable/delete without
deleting shared home/native data; worker-specific or all-worker policy settings;
on-demand discovery of host localhost/LAN web services and selected shortcuts;
reviewed VPN exposure; selected supported app login export to private NAS
`apps-login-password.md`; and supported password changes with clear adapter limits.
Build/test/deploy on Dell and solo Playwright CLI operation remain authorized.
No background network/subnet or credential harvesting is implied. Native provider
stores stay unchanged. Hash-only passwords cannot be recovered; unsupported apps
need manual entry or their existing administration UI. Root actions stay typed,
owner-authenticated and reviewed. VPN bootstrap must preserve an existing
WireGuard/WG-easy installation and expose external-router limitations honestly.

Implementation proceeds through dependency-safe increments under the frozen
`delivery-authority-gui.json` delegation. Optimization uses repeated baseline and
after measurements, bounded scans/work, no hidden-view polling and a diminishing
returns stop rule; it cannot prove that no conceivable optimization remains.
Historical baseline was 0.2.2. The final 0.3.0 deployment and scoped acceptance are recorded below.

Owner clarification: preserve safety when optimizing. Apps without an existing
password keep their existing authentication behavior; do not add a password,
authentication proxy or other app security mechanism during discovery, shortcut
creation or VPN setup. Existing VPN access controls still apply. Password export
and change adapters only handle explicitly selected apps with existing supported
login mechanisms.

First implementation checkpoint: bounded filename-only NAS/Storage search and
per-worker preset/workspace overrides are implemented. Debian checks passed:
34 Rust unit tests, Clippy, release build, 30 native filesystem checks, 66 native
owner/API checks, 26 browser contract tests, and real sandbox checks including
individual-worker overrides and disabled launches. These checks do not establish
the remaining setup, discovery, worker lifecycle or password GUI outcomes.

Second implementation checkpoint: explicit host-listener web discovery and
reviewed additional-app VPN relay GUI are implemented. Discovery uses at most
64 host sockets, eight bounded HEAD probes at a time, no credentials, no redirects
and no persistent polling. Additional relays bind exclusively to wg0/10.8.0.1,
preserve app authentication, reserve built-in/internal ports, persist privately,
and close active streams on removal. Existing UFW rules must be preserved.
Debian checks passed: 38 Rust tests, Clippy, release build, 69 native PAM/API
checks, 28 browser contracts, and the new isolated-network typed-helper test
covering actual interface denial, stream preservation, revocation and persistence.
An initial test incorrectly treated host-local traffic as LAN ingress; the
discriminating veth/network-namespace check now tests actual foreign-interface
ingress. This is not fresh WireGuard bootstrap, encrypted dynamic-relay acceptance,
GUI worker lifecycle, password management or deployment acceptance. Those remain
open; production remains 0.2.2.

Third implementation checkpoint: selected supported existing public web-login
export and manual existing-login entry GUI save `apps-login-password.md` through
the NAS service actor. No provider/native auth stores are inspected. Empty-password
apps need no entry; export never changes their authentication. New files are 0600,
replacement is version-bound and explicitly confirmed, symlinks/hardlink aliases
are rejected, and ordinary NAS deletion leaves no hidden credential copy. The
initial supported automatic source is the already configured public OpenCode/DSH
LAN bridge login; other logins remain manual/native-app administration. Password
change adapters are still pending. Debian passed 39 Rust tests, Clippy/release,
78 native owner/API checks, 35 private-mount filesystem checks and 29 browser
contracts. Synthetic secrets were checked for response/log leakage. Stream adapter
RSS samples for 16/64 MiB uploads were 4408/4200 KiB; these are memory observations,
not electricity measurements. This increment is not deployed yet.

Fourth implementation checkpoint: the existing public OpenCode web/DSH LAN
bridge login has an explicit password-change GUI. It requires a configured
original login; absent/anonymous apps cannot gain authentication through this
adapter. Native backend/provider credentials remain unchanged. A private root
override persists rotation, new connections use the updated cached login and
active public/backend streams close on rotation. A password export is refreshed
only by a separate explicit export operation. Uncertain post-rename durability
fails closed. Debian passed Clippy/release, 39 Rust tests, 78 native owner/API
checks, 30 browser contracts and 19 isolated typed-helper/network checks including
old/new password acceptance, active backend disconnection, restart persistence,
and refusal to introduce authentication without an original login. These are
synthetic accounts; no production password was inspected or changed. GUI worker
lifecycle, complete onboarding/bootstrap, final measurements and deployment remain
open.

Fifth implementation checkpoint: the setup GUI detects the three supported
harness executables without executing them, reviews selected/all account
create/repair/remove jobs, links individual permission editing, toggles selected
or all worker launches, and starts supported existing web units. Provisioning
reuses the existing metadata/ACL classifier; it does not install apps or rewrite
native auth. Jobs publish a pending policy before stopping workers, preserve ACL
backups and reapply custom rules before marking enforcement complete. Removed
names become locked UID/GID tombstones with retained files; recreation uses new
identities. A private journal repairs interrupted user/group retirement. Metadata
inventory is bounded at 100k entries/15s before changes; job subprocesses are
bounded at 300s. Debian passed 24 isolated actual account/ACL/helper checks,
including failed retirement repair, custom Block reapplication and failed pending
policy recovery; 84 native PAM/API checks; and 32 browser contracts. No production
account was created, removed or reconfigured for these fixtures. Package dependencies
now explicitly include passwd and iproute2. Final packaging, efficiency comparison,
Playwright CLI and deployment remain open.


## Current authorized product integration, 2026-10-15

P1–P7 now have integrated Rust/UI/package implementations on
`codex/h07p-product`; the historical baseline rows below are not current source
coverage. **Turtle Shell 0.2.2 is installed and running on Dell Debian**, built from
`55da5e5d8ebc3e7aff4cab4efab58ce2a3dd815c`.
[Deployment evidence](evidence/product-deployed-20261016.md) records package identity,
actual install/update/repair, rollback recovery, runtime UIDs, native tests,
Playwright CLI and nine-service encrypted VPN verification. Earlier
[native evidence](evidence/product-native-20261015.md) remains a dated checkpoint.
This is package/physical-runtime verification, not human Android acceptance,
fresh hosted CI, blanket credential protection or complete energy/performance proof.
The earlier permissive shared-home model remains the default `none` preset.

## Historical outcomes and dependencies at the planning baseline

| Slice | Observable result | State / prerequisite |
| --- | --- | --- |
| F0 framework | Navigable contracts, focused skills, executable handoff and hosted structural guards | Refresh CI-verified at 0b6a384; [run 38621848508](https://github.com/huou07/huou07-playground/actions/runs/38621848508); subsequent documentation finalization recorded below |
| P1 Rust baseline | Existing UI and read APIs work with fixture parity and comparable resource evidence | In progress; health/static CI-verified, metrics and remaining read APIs/resources unverified |
| P2 owner and policy | Independent owner login, rule editor, templates, dry-run, revisioned apply and redacted audit | Planned; build on Rust boundary; required before private/mutating control APIs |
| P3 actual isolation | Managed workers cannot administer themselves; Block/Allow and balance broker enforced in Debian VM | Planned; depends on P2; actual Linux workers plus positive/negative cases |
| P4 detect | Owner-selected redacted scan proposals, manual selection and no changes before Apply | Planned; depends on owner authority and policy apply path |
| P5 private NAS | Owner operations/previews, dogfood GUI Block and actual worker/API denial | Planned; depends on P2/P3; NAS private from creation, never an unprotected demo |
| P6 Storage | Host browse, operations/previews, copied path and accurate capacity | Planned; owner identity and safe file adapter required; preserve NAS/admin boundary |
| P7 efficiency and packaging | Measured journey/resource improvements and reliable Linux .deb lifecycle | Planned; compare throughout migration; package/isolation/journey evidence before release |

## Historical P1 planning baseline (superseded by deployed source above)

| Boundary | State | Next observable evidence |
| --- | --- | --- |
| P1.1 health/static | CI-verified at c171e5e | Retain HTTP/header/traversal and loopback regressions |
| P1.2 GET /api/metrics | Unimplemented in Rust at inspected baseline | Same synthetic inputs/sampling state match Python; Home/System/Storage telemetry renders actual Rust responses; hosted idle/open comparison with raw sanitized samples |
| P1.3 remaining safe read APIs | Planned | Port incrementally using the [source map](IMPLEMENTATION.md); real HTTP fixture parity and unavailable/timeout states |
| P1.4 full dashboard/read parity and resource budgets | Unverified | Browser runs real Rust, not only Python/intercepts; same-workload repeat measurements with variance and numeric budgets established from data |

Start P1.2 by locating `web/app.py:linux_metrics`, its helper functions and
existing Python fixtures, `web/static/app.js:paint` and the Rust server.
Reuse the existing workspace and checked-in lockfile. Define fixture boundaries
for proc/sys/counter/clock/command inputs, including null, denied, malformed and
counter-reset cases. Preserve design assets and reference implementation.
Do not read real owner credentials or change host telemetry/power configuration.
Use the [implementation prompt](prompts/IMPLEMENT-TS.md) for execution.

P1 closes only when selected read APIs and the preserved dashboard have actual
Rust parity plus comparable resource observations; health/static alone is partial.
Sensitive launch links, owner mutations and private APIs require P2 authorization;
parity must not reproduce an insecure access model.

## Evidence ledger

- Earlier F0 source `ed4cc8f99b3e77bfe89624990e73c79332d3a3ca`:
  [run 38611677690](https://github.com/huou07/huou07-playground/actions/runs/38611677690)
  passed framework/legacy and Python browser jobs.
- P1.1 source `c171e5e42799333aec72ea9b2a3c2c7608f240e3`, branch
  `codex/p1-rust-health-static`:
  [run 38619770803](https://github.com/huou07/huou07-playground/actions/runs/38619770803)
  passed locked Rust format/Clippy/test/release/HTTP smoke, framework/legacy checks
  and Python browser acceptance. Missing-lock bootstrap steps were skipped.
  Browser runner starts Python: this is not Rust dashboard parity.
- Those public run/job results were re-read on 2026-10-15 through GitHub API.
  Source inspection for this refresh stabilized at
  `67dbcda735b5e1eb7d4b889cfd9bc749d5290571`, initially clean, matching the remote
  feature branch. The initial Hub status snapshot had shown c171e5e plus one dirty
  file; a subsequent external evidence commit advanced HEAD before our edits.
  No external work was overwritten. The Hub has unrelated registry/ops changes.
- F0 refresh source `0b6a3847bbf67cf34c197b7d3d6dc48f9dbf81b4`, branch
  `codex/h07p-framework-refresh`:
  [run 38621848508](https://github.com/huou07/huou07-playground/actions/runs/38621848508)
  completed successfully. All three jobs passed: framework links/metadata/15
  declared route cases, legacy plus locked Rust gates/HTTP smoke, and Python
  browser acceptance. Source docs, navigation, rule limitations, focused project
  skills, prompt and structural/CI guards changed; no product code changed.
  Later documentation finalization adds the package data-protection contract,
  current prompt-assist evidence and this ledger. The run above remains evidence
  for its exact source; inspect the latest branch run for subsequent revisions.
  No local product tests/builds/benchmarks/installers were run. Scoped Git whitespace
  check and a fully redacted Gitleaks stdin scan of the staged framework diff passed;
  scanner coverage is that diff only, not historical source or host data. Manual
  trust review retained pinned actions, read-only CI tokens, hosted targets and
  owner/worker boundaries. Existing licences/deployment history retained; Git
  commits/diff provide rollback. No release, merge or host deployment performed.
- Discovery changed during this task: the initial DSH catalog exposed eight
  shared skills and a prompt-assist attempt returned unknown/unavailable. After
  the replacement catalog added `prompt-assist`, the current DSH loader returned
  its full body successfully and the prompt was revised using it. The eight
  shared bodies were also loaded through this session's DSH loader. Project
  bodies were read as repository references; live Turtle Shell project-skill discovery
  and model-routing performance remain unverified.

## Product verification refresh, 2026-10-15

Implemented: required 360px coverage, desktop dark/light screenshots, navigation
focus entry/cycling/restore and Escape, persistent live save status, failure trace
artifacts and a separate Rust health/static browser lane. UI fixtures remain
synthetic; the existing Python registry journey is retained. Exact product source
`dee548fc9175b4b2b1e5c740f359f0cf8a763147` passed all four jobs in
[hosted run 38678354948](https://github.com/huou07/huou07-playground/actions/runs/38678354948):
framework, existing checks, Python browser and actual Rust browser. Both browser
lanes passed four tests, including the stable Theme combobox name regression.
This accepts those scoped contracts, not backend read parity or visual polish;
the retained screenshots still need human/vision review.

Local OS lab design and preflight were recorded in
[VALIDATION](VALIDATION.md#disposable-os-lab). No guest or live security test ran.
The owner installed a dedicated `ts-lab` account (UID 985) with KVM API 12, but
the immutable Debian base and synthetic seed were never supplied, so no lab
profile was ever enabled. The whole lab — the `.h07p-dev` work directory, the
account cleanup and the QEMU procedure — was removed on 2026-12-01; hosted CI
runners are the disposable environment now. No self-hosted runner or live
production policy was introduced.

## Acceptance gaps and working rules

Metrics/read parity, owner authentication, real worker isolation/revocation,
detection redaction, private NAS/Storage journeys, Debian package lifecycle,
reproducible performance/resource budgets, target-hardware energy and human UX/
owner acceptance remain unverified. The existing CI is not evidence for them.

Keep each slice reviewable and continue until its observed outcome exists.
Update this tracker instead of another TODO/plan or session journal.
Link exact source/run/artifact identities and limitations for the changed claim;
a later documentation commit does not retroactively validate new product code.
A failed gate gets a discriminating next check. Redis requires the architecture
comparison gate. No production isolation/release claim until the relevant real
P2/P3/P5 journeys and package gates pass under current owner authorization.

## Owner-requested Mac intake and Debian harness account migration, 2026-10-15 — historical

Scope: merge the Debian source/working changes into the existing Mac project,
preserve the Mac migration history, and deploy three permissive shared-home
harness users. This is separate from implementing the future Rust policy/NAS
product. The owner authorizes Debian build/test execution and the host cutover
for this task; native harness login/model calls are excluded from acceptance.

Source intake preserved Mac `58106d8` and Debian `805861c` through merge
`ff873ef`; Debian's two modified files and five untracked hardening files are
preserved in `96121b7`. Mac's previous branch is retained as
`backup/macos-before-debian-20261015`; Debian's previous dirty tree is retained
in its named pre-integration stash. Neither history was reset or replaced.
The shared working branch is `codex/debian-harness-acl`.

Implemented and deployed on Debian at the time (all removed 2026-11-24):
`dsh-worker` (UID 995), `codex-worker` (994), `opencode-worker` (993), each with
`/home/huou07` as HOME. Existing CLI
installations are reused. The DSH/OpenCode owner user services are disabled;
`dsh.service` and `opencode-web.service` run under their respective UIDs.
Codex has an owner entry point without starting a daemon or signing in.
The account/ACL implementation and its `deploy/harness-workers/` documentation
were deleted on 2026-11-24 with the worker arrangement; this paragraph is the
remaining dated record.

Real host evidence: ACL cutover inventoried 1,259,492 shared paths, 32,103
read-only paths, 803 private boundaries and six native store roots after
creating the private owner secret directory. The original root-only ACL/owner
snapshot is `/var/backups/ts-harness-workers/20261015-220803/acl.restore`.
No credential contents were copied into the snapshot or into the Mac checkout.
Private denials were reconciled after shared grants, including a hardlink
regression; the additional credential filename sweep found no extra matches.

Verification on Debian:

- Real-UID verification: 119 assertions passed for shared create/read/edit/
  rename, project AGENTS/skills access, shared installed launchers, Git trust,
  cross-harness denial of synthetic native secrets, owner secret denial,
  rename-substitution denial, sudo/owner switching/Docker denial and actual
  running service UID/no-new-privileges/process-environment separation.
- Existing Python/shell checks, Rust 1.90 locked format/Clippy/test/release
  build and real HTTP smoke passed. Rust has four unit tests; the Python suite
  includes the account-policy regressions.
- Python browser lane: four tests passed. Actual Rust browser lane: four tests
  passed. These preserve the previously scoped UI/health/static acceptance;
  synthetic browser APIs do not establish unimplemented Rust read parity.
- Live HTTP checks returned 200 for dashboard health, metrics, apps, VPN,
  files, LiteLLM readiness and OmniRoute health. DSH/OpenCode and the owner
  launch endpoint rejected unauthenticated access with 401. Both new system
  units parsed successfully and ran without automatic restarts at inspection.

The pinned Rust 1.90 toolchain and the locked browser test runtime were prepared
once under the shared owner installation for these authorized tests. No separate
harness app installation, external model/API call, native CLI login or claim of
complete future P2/P3 enforcement was made. New public-mode secrets in arbitrary
shared files and indirect attacks through owner-executed shared code remain
limitations of the expressly requested permissive model. Future private owner
data belongs in the protected stores, especially `~/.secrets`.

## Resource and safety verification checkpoint, 2026-10-16

Worker preparation now stages bounded metadata in a disposable, root-private SQLite
plan instead of retaining the entire home inventory in RAM. Limits are five million
entries / 300 seconds for inspection and 900 seconds for the reviewed job. Progress
is job-bound; ACL rollback snapshots remain private and completed snapshots persist.
A metadata-only Dell inspection visited 1,319,015 entries in 8.958 seconds, with
15,544 KiB peak RSS; it changed no permissions or account data. Synthetic namespace
tests exercise real account creation, retirement/recreation, disabled preservation,
custom Block reapplication, interrupted repair and worker-owned Block rejection.

Telemetry is route/visibility-aware. Playwright CLI against synthetic PAM sessions
observed nine unrelated API requests in a 16-second NAS baseline window versus zero
with the candidate. NAS list median/p95 observations were 9.3/11.8 and 9.8/12.5 ms
baseline, 10.1/12.8 ms candidate; these small differences do not establish a latency
improvement or an electricity saving. Candidate GUI discovery, selected login
export defaults, filename search and mobile worker layout passed without page errors.
Generated login files support version-bound selected-entry merge; manual edits
disable automatic merge and require explicit replacement. No authentication is
added to anonymous apps. Packaging/deployment acceptance remains pending here.

## GUI deployment acceptance — 0.3.0

Source `0378a1d` was packaged reproducibly, passed Lintian, and installed on Dell
through the guided updater. Doctor reports 0.3.0 and all four managed services
active. Real encrypted WireGuard transport passed all nine declared services and
the 70,642-byte GUI asset. Three installed-candidate Playwright CLI runs each had
zero unrelated NAS-view requests; synthetic authenticated GUI and mobile checks
passed. Final verification: 41 Rust tests, Clippy, 105 legacy checks, 85 native
PAM/API checks, 37 filesystem checks, 27 account/ACL checks, 19 dynamic relay
checks, 31 Guard checks, 34 browser contracts and actual sandbox/cgroup/package
lifecycle fixtures. Production metadata checks confirm three distinct worker UIDs,
shared home, no sudo and protected store denial without reading credential values.

[Deployment evidence](evidence/gui-deployed-20261016.md) records exact artifacts,
measured resource observations and limits. This completes the Dell GUI amendment
within the supported adapters; it is not human Android acceptance, arbitrary-app
password recovery or universal fresh VPN/router bootstrap. Frozen delegation state
remains owner-controlled.

## Android VPN timeout investigation, 2026-10-15

The owner reports Android WireGuard timing out at `http://10.8.0.1:8765/`.
Mac requests through WireGuard succeed; that does not establish Android access.
Server listeners and UFW cover all nine declared private service ports. Packet
headers show peer `10.8.0.2` reaching dashboard TCP and the server sending replies.
This disproves a blanket missing-listener/firewall diagnosis for that peer.
Large responses were retransmitted. The server wg0 MTU was first temporarily
reduced from 1420 to 1280. The owner confirmed Android is `10.8.0.2/32`, endpoint
`123.21.137.86:3478`, allowed destination `10.8.0.1/32`. A subsequent packet-header
capture at 23:00 showed Android acknowledging large response blocks and opening
multiple follow-up resource requests, unlike the earlier retransmission stall.
This supports the mobile-path MTU diagnosis; visual confirmation from the phone
is still pending. The server/interface and future-profile default MTUs were
then saved as 1280 in wg-easy and its generated config without restarting the
tunnel. Existing endpoint, addresses, peers and keys were preserved. The
[MTU utility](../deploy/configure-wg-mtu.py) retains numeric-only rollback values
under `/var/backups/ts-wg-mtu/`; no key copies are made.

A separate real failure was fixed: OmniRoute API/live listeners were bound to
container loopback, unreachable from Podman's published ports. The existing
Quadlet now binds those listeners to the container interface and permits the
VPN dashboard origin. Host publication remains on 127.0.0.1 and existing wg0
relays; no LAN/public port publication was introduced. The owner Quadlet was
updated and only OmniRoute restarted, retaining its data and Redis pod.

Actual Mac-over-WireGuard evidence after deployment: dashboard 200, Cockpit
HTTPS 200, LiteLLM 200, wg-easy 302, DSH/OpenCode 401, OmniRoute web health 200,
API `/v1/models` 401 (previously empty connection), live HTTP 404 (previously
empty connection). The live WebSocket accepts an upgrade then rejects a foreign
origin with `FORBIDDEN_ORIGIN`, and the permitted VPN origin without a login
with `UNAUTHORIZED`; these are authentication checks, not model/API calls.
Authenticated native/model workflows and Android UI acceptance remain
unverified. Runtime, saved interface config and saved default were each read
back as 1280. Reboot persistence is configured, not reboot-tested. For rollback,
restore the numeric interface/default values from the utility's root-only JSON
record, replace only the MTU line in `wg0.conf`, then set the live interface MTU
to the restored value. Never dump the WireGuard configuration or database keys.


## Owner amendment — installer and Credential Guard, 2026-10-16

The owner requests a beginner-friendly install/update/dependency diagnosis/repair/
uninstall flow and safe cleanup of secret-bearing logs, prefers solo execution
and Playwright CLI, and renews authorization for bounded synthetic testing and
deployment on Dell Debian. The guided installer is implemented and deployed in
0.2.2. The Credential Guard half of this amendment was withdrawn on 2026-12-01:
its detection, cleanup and UI were removed from the product, and this section
stays only as the record of what was once promised. Existing native
authentication stays unchanged and its same-UID limitation is explicit. This
amendment extends the current delivery rather than canceling the original
P1–P7/VPN/deployment objective.

## Turtle Shell rename and fan telemetry, 2026-12-01 — implemented, merged in #11

The owner renamed the project and product from `huou07-playground` / H07P to
**Turtle Shell (TS)** and asked for fan-speed display on the dashboard. The
direction is unchanged: one small web app to manage remote servers over VPN,
optimized for light resource use, low mobile data, and easy setup.

Rename coverage (behaviour preserved; no telemetry, route, auth or packaging
semantics were altered):

- Product and prose: every tracked file; display strings, page titles, unit
  descriptions and installer copy now read Turtle Shell.
- Code: crate and binary `h07p-server` → `ts-server`; `X-H07P-CSRF` → `X-TS-CSRF`;
  `X-H07P-Truncated` → `X-TS-Truncated`; cookie `h07p_owner` → `ts_owner`; JS
  entries `window.h07pFetch`/`h07pSessionReady`, event `h07p-owner-session`;
  `HUOU07_E2E_*` → `TS_E2E_*`; `H07P_*` env vars → `TS_*`.
- Paths: `/opt|/etc|/var/lib|/var/cache|/usr/lib|/var/backups/huou07-playground`
  → `turtle-shell`; systemd units `huou07-playground*.service|.timer` →
  `turtle-shell*`; 31 tracked files renamed.
- Deliberately **not** renamed, because they are historical facts or belong to
  other services: `codex/h07p-*` branch names, published release/CI run URLs,
  `huou07-playground_<version>_amd64.deb` artifact names, and the live
  `huou07-ddns`, `huou07-wg-easy`, `huou07-wg-endpoint`, `huou07-dsh` and
  `huou07-opencode` units. The `.h07p-dev` lab was later deleted outright.
- The on-disk checkout stays at `/home/huou07/Projects/H07P`; documents and CI
  that assume a checkout path use `/home/huou07/Projects/TurtleShell`, which is
  what a fresh clone uses.

Fan speed rides the existing `/api/metrics` sample, so it adds no request and no
mobile data:

- `crates/server/src/telemetry.rs` `fans_from()` reads `/sys/class/hwmon/*/fan*_input`,
  bounds readings to 40 000 RPM, caps the list at 16, and deduplicates one
  physical fan exposed by two drivers (`dell_smm` and `dell_ddv`), preferring the
  driver that provides a real label. `fan*_label` is allowed to be unreadable —
  `dell_smm` returns EINVAL — and the attribute stem is used instead.
- The payload gains `fans: {available, fans[], max_rpm, count, measurement}` and
  returns `null` when the host has no tachometer, so a VM shows absence rather
  than a fabricated `0 RPM`.
- `web/app.py` `fan_metrics()` mirrors the same rules for the Python reference.
- UI: a seventh Fan card, a Settings → Visible metrics toggle, and a Fans row in
  the Machine panel (`web/static/index.html`, `web/static/app.js`).
- Observed on the live host (`hwmon2 dell_ddv`, `fan1_label` = `CPU Fan`):
  `{"available": true, "fans": [{"label": "CPU Fan", "rpm": 2818, ...}], "max_rpm": 2818, "count": 1}`.

Verification at merge: `cargo test --workspace` 49 passed (3 new fan tests plus
the duplicate-sensor case), `python3 -m unittest discover -s tests` 138 passed
(3 new `fan_metrics` cases), `make check` exit 0, `python3 tools/check-framework.py`
OK, a live `web/app.py` run served the new markup and `/app.js` with `paintFans`,
and main CI run 46672301322 was green for every job. Since #12 removed the guard
and scan tests, the current counts are 37 Rust and 135 Python tests.

## Dashboard UX rework: Home, Terminal, Permissions, icon Files, full Storage, 2026-12-02 — implemented and released in v0.3.12

The owner asked for one pass over the dashboard: fan speed as a percentage with a
bar, a real in-app terminal instead of the Cockpit link, Home absorbing the System
page, firewall status on Permissions, start/stop/restart on app cards, a Finder-like
icon grid for Files without the capacity panel, Storage as a complete file manager,
and lower resource use. The first pass was local only — no push, tag or release —
and DSH and liteLLM had to keep running; the owner authorized publication of the
finished tree on 2026-12-02, which shipped as `v0.3.12`.

- **Fan percentage.** `fans_from()` in `crates/server/src/telemetry.rs` reads the
  kernel's rated ceiling `fan*_max`, emits `cap_rpm` per fan and a top-level
  `percent`, and leaves the percentage `null` when a driver publishes no ceiling —
  a missing ceiling is not 100%. `paintFans()` in `web/static/app.js` headlines the
  percentage, draws `#fans-bar`, and falls back to RPM only with the bar muted.
  Test: `telemetry::tests::fan_percent_uses_the_hardware_cap_and_stays_unknown_without_one`.
- **Terminal.** New `crates/server/src/terminal.rs` plus `web/static/terminal.js`:
  POST `/api/terminal/ticket` mints a 64-hex single-use ticket (60 s), the gate in
  `crates/server/src/api.rs` accepts the WebSocket upgrade only with an unredeemed
  ticket, and the handler spawns a login shell on a `openpty` pair with
  `setsid`/`TIOCSCTTY` and `TIOCSWINSZ`. Bounded queues (64 out, 32 in), 6 sessions,
  65 536-byte input frames and a 30-minute idle close keep it small. The front end
  vendors `xterm.js` 6.0.0 + `addon-fit` under `web/static/vendor/xterm/` and adds a
  Termius-style key strip (latched Ctrl, long-press repeat), clipboard buttons,
  Expand, reconnect, and a resize observer that re-fits the PTY.
- **System tab removed.** `#page-system` is gone; its Machine, Memory and Graphics
  panels live on Home, `metricsView()` is `['home','network']`, and the route list,
  `docs/UX.md` and both browser specs were updated. No `#machine-*` id changed, so
  `paint()` is untouched except for the deleted `#storage-detail` write.
- **Permissions reports the firewall.** `/api/firewall` (Rust, cached 10 s) and the
  same endpoint in `web/app.py` parse `ufw status verbose` into status, logging,
  three default policies and the rules; both try the unprivileged call first and
  `sudo -n` second, and both return `available: false` with a reason when neither
  works, never `active: false`. Tests:
  `telemetry::tests::firewall_status_separates_unreadable_from_inactive` and
  `test_firewall_endpoint_reports_parsed_rules_and_policies` /
  `test_unreadable_firewall_is_never_reported_as_inactive`.
- **App service control.** `POST /api/apps/service` runs `start|stop|restart` for a
  registry app whose unit the server resolved itself. A request can never name a
  unit or smuggle flags: the name is matched against the owner's registry, then
  against a unit list the server reads (60-second cache), then against the port the
  app's URL listens on. Resolution order is the registry's `service` field, a name
  derived from the app (`slug.service`, `huou07-*`, `kiri-*`), and finally the
  port — declared by a unit file (`--port 4000`, `PORT=51821`, `:20128`), by its
  `ExecStart` launcher script (`PORT = 3080`), or, when nothing declares it, by the
  `/proc` socket inode that owns the listening socket. A port two units claim is
  left unattributed instead of guessed. Two defects fixed here: `command()` cleared
  the environment, so `systemctl --user` could not reach `user@1000.service` and
  every owner unit looked absent; and unit existence was tested in the system scope
  before the user scope, so `dsh.service` and `opencode-web.service` never resolved.
  `unit_state()` now uses `LoadState,ActiveState` to tell "this manager never heard
  of it" from a real `inactive`. Result on this host: all four registered apps carry
  a unit and the three buttons, and `restart`/`stop`/`start` were exercised against a
  throwaway unit that was removed afterwards. Tests:
  `an_app_url_port_identifies_its_unit_and_ambiguous_ports_stay_unresolved`,
  `a_port_with_two_claimants_is_not_attributed`,
  `only_listening_sockets_claim_a_port`, `a_unit_file_declares_only_its_own_port`,
  `a_launcher_declares_its_port_and_nothing_else`, `exec_start_targets_are_read_safely`.
- **Files and Storage.** `fileBrowser(root, area, mode)` in `web/static/product.js`
  now has two presentations of one implementation: `icons` renders a tile grid with
  inline SVG kind glyphs whose accessible name is the file name, a select-all and
  sort pair in the toolbar, and no capacity readout; `manager` keeps the sortable
  table and the total/used/free/available panel and adds a details column, place
  chips, Open and New file. The Rust `fs_list` computes `capacity()` only for
  `area == "storage"`, so the NAS list no longer calls `statvfs`.
- **Storage was unusable on this host, and the cause was not the UI.** `/` carries
  `getfacl` entry `user:huou07:--x` (search only), so `fs_list` at `/` answered
  `Permission denied (os error 13)` and Storage failed at first paint. Fixed at the
  owner: `files::root()` opens the area root with `O_PATH`, `directory()` uses
  `O_PATH` for every intermediate component and `O_RDONLY` only for the directory
  being read, and the new `fs_places` op reports the directories the account can
  actually read (`Home`, `Temporary`, `System config`, `Variable data`, `Logs`,
  `Mounts`, `Removable`, `Services`, `Optional`, `Local installs`, `Runtime`). The
  browser starts at the first place and explains a folder it may not list in plain
  words instead of printing an errno. New op `fs_mutate` action `create` makes an
  empty file. Test: `storage_offers_readable_places_instead_of_only_the_root`.
- **Home layout.** The seven original cards plus a new Network card wrap four per
  row and stretch to fill it, so no card is left alone on a half-empty row; the
  shortcut row sits under the heading; Machine stays beside a Memory/Graphics/Drives
  stack so panels keep their own height instead of being stretched. No horizontal
  overflow measured at 1440, 820 and 390 px.
- **Resource use.** No new polling: the terminal connects only when opened, the
  firewall rides the existing operations refresh for `permissions`, and capacity is
  no longer sampled for NAS listings.

Verification: `make check` exit 0 (52 Rust tests including five terminal tests —
tickets, expiry, unique tokens, the shell choice and a real `openpty` round trip —
plus the port-resolution and places tests, 189 Python tests, Clippy and rustfmt
clean). `TS_E2E_BACKEND=rust node tests/e2e/run.mjs` 28 passed and
`node tests/e2e/run.mjs` (Python backend) 28 passed, including the new
`Storage opens a readable place and explains a root it may not list`
contract and the new
`fan percentage, firewall status and app service controls render from live payloads`
and `terminal opens xterm, sends one frame per keystroke batch and closes on sign out`
contracts, and the 360 px/desktop dark and light layout evidence. Live checks after
deployment: `/`, `/api/health`, `/terminal.js`, `/vendor/xterm/xterm.js`,
`/vendor/xterm/xterm.css` all 200; `/api/terminal/ticket`, `/api/apps/service` and
`/api/terminal/socket` (no or forged ticket) all 401 for an anonymous caller. The release is installed on this host under
`~/.local/lib/turtle-shell/releases/<stamp>` with `current` repointed and only the
two `turtle-shell*` user units restarted; `dsh.service`, `opencode-web.service` and
the liteLLM container were not touched.

## Terminal opens on its own, Storage opens on icons, 2026-12-02 — implemented and released in v0.3.12

The owner asked for two follow-ups: opening the Terminal tab should show a shell
with no intermediate "Open terminal" button, and Storage should lead with icons
instead of text.

- **Terminal auto-connect.** `web/static/terminal.js` no longer has an idle panel
  or an open button (`#terminal-idle`/`#terminal-open` are gone from
  `web/static/index.html`). The `ts-route` listener calls `connectWhenOwner()`,
  which awaits `window.tsSessionReady` first — a ticket request sent before sign-in
  would be a 401 and would pop the sign-in dialog as if the session expired. A
  `state.connecting` flag makes a double route event and a manual Reconnect
  idempotent, and the e2e contract asserts exactly one `/api/terminal/ticket`
  request. Signing out keeps the surface on the page and reports "Signed out";
  signing back in while on `#/ssh` re-opens the shell.
- **Storage leads with icons.** `fileBrowser()` now always builds both the tile
  grid and the table and switches with a segmented Icons/List control
  (`[data-view-mode]`, `aria-pressed`) in the view toolbar; the grid is the default
  for both areas, the table is opt-in and remembers the choice in
  `localStorage.storageView`. Select-all, sort-by and sort-direction moved into one
  shared toolbar row so the two surfaces cannot drift. The details column is
  table-only. Mass actions, upload/download, rename, cut/copy/paste, delete and
  keyboard accelerators are unchanged and work in both views.

Verification: `make check` exit 0 (52 Rust, 189 Python, clippy+fmt clean),
`node tests/e2e/run.mjs` 28 passed and `TS_E2E_BACKEND=rust node
tests/e2e/run.mjs` 28 passed. The dashboard spec now filters the known xterm
inline-style CSP violation, which the production CSP (`style-src 'self'`,
deliberately unchanged) will always log while the terminal renders correctly.
Live after deploy: `#/ssh` reaches "Connected" with a `huou07@debian:~$` prompt and
no button; `#/storage` renders 263 icon tiles, the List switch shows 263 table rows
with the details column, and 390 px shows no horizontal overflow.

## Bounded item area for Files and Storage, 2026-12-02 — implemented and released in v0.3.12

A long folder used to stretch both file pages, pushing the toolbar and status off
screen. `fileBrowser()` in `web/static/product.js` now wraps the grid and table in
`div.file-scroll` and `fitScroller()` bounds it to the space the viewport leaves
(re-measured on `render`, `ts-route`, `resize` and a `ResizeObserver`). CSS adds
`overflow:auto`, `overscroll-behavior:contain`, a thin quiet scrollbar and an inset
edge only when the content actually overflows. Two chrome costs were paid back to
the items: the four-cell capacity panel became one line (hidden on phones) and the
toolbar became a single sideways-scrolling row placed above the items.

Also caught here: while trimming `web/static/navigation.css` I removed the global
`*[hidden]{display:none!important}` rule, which silently disabled every `hidden`
attribute in the app (inactive service rows stayed visible). The failing dashboard
contract caught it and the rule is restored.

Verification: `make check` exit 0 (52 Rust, 189 Python, clippy+fmt clean),
`node tests/e2e/run.mjs` 28 passed, `TS_E2E_BACKEND=rust node tests/e2e/run.mjs`
28 passed. The layout contract now asserts the item box never exceeds the viewport,
the document stays within one box of it, and `scrollTop` moves when content
overflows. Measured live with 263 entries: 1440×900 → 313 px box over 3482 px of
content; 1440×1400 → 813 px; 390×844 → 276 px box over 7746 px, document ≤ window
+ 40 px in all three.

## One chrome bar, LAN NAS sharing, a one-screen Home, 2026-12-02 — implemented and released in v0.3.12

Owner feedback on the rework: the search and address bars still ate the file
pages, the grid left a wide empty column on the right, the terminal demanded a
Reconnect tap even after signing in, Home still scrolled, and the NAS had no way
to be reached from the LAN.

- **File chrome** (`web/static/product.js`): four rows collapsed into one
  `.browser-bar` (Up, breadcrumbs, Find disclosure, Tools disclosure with the path
  field, view switch). The status paragraph moved into the footer. `.product-main`
  carries `data-file-view` (renamed from `data-view`, which collided with the page
  marker) and shows the details column only in list view, so the grid went from
  899 px to 1145 px wide — eleven columns at 1440 px and 4 at 390 px, with no gap
  to the panel edge. A control inside a closed `<details>` cannot be focused, so
  the search row is a sibling of Tools, not a child.
- **Terminal** (`web/static/product.js`, `web/static/terminal.js`): the real bug
  was `window.tsSessionReady`, a page-load promise that stayed `null` after a
  sign-in on the SSH page, so `connectWhenOwner()` bailed and only Reconnect
  worked. It is now a single-flight that resets on sign-in, 401 and logout, with
  `window.tsSession()` as the live getter.
- **Home** (`web/static/style.css`, `web/static/index.html`): density tuned per
  breakpoint instead of deleting facts. `.content:has(#page-home:not([hidden]))`
  replaces a `.content` descendant selector that could never match. Measured
  1440×900, 1280×800, 390×844 → document height equals the viewport.
- **NAS over LAN** (`crates/server/src/lan.rs`, `crates/server/src/api.rs`,
  `crates/server/src/telemetry.rs`, `web/static/app.js`): `Share on LAN` in the
  Files heading opens a second listener on the private IPv4 address at
  `LAN_PORT = 8766`, adds one `ufw` rule scoped to the /24 with a comment, and
  publishes the URL next to the badge. The listener forwards the TCP stream to the
  loopback server, so cookie, CSRF and origin checks all still apply and the LAN
  still requires sign-in. `GET/POST /api/nas/lan` reports and changes the state;
  the preference lives in `$TS_STATE_DIR/lan.json` and is restored at boot. The
  first version blocked in `accept()`, so switching on worked and switching off
  left the port bound — the accept loop is now non-blocking with a 150 ms poll and
  a regression test, `lan::tests::stopping_sharing_releases_the_port`.
- The firewall collector gained `nas_lan: {port, open}` so the Permissions page
  reports the rule the switch adds.

Verification: `make check` exit 0 (57 Rust, 189 Python, clippy+fmt clean),
`node tests/e2e/run.mjs` 32 passed, `TS_E2E_BACKEND=rust node tests/e2e/run.mjs`
32 passed. New browser contracts: the NAS switch publishes one address and
explains a refusal, the terminal opens with no Reconnect tap after signing in on
that page, both file surfaces keep one chrome bar and give the icons the width,
and Home fits a phone screen with all eight cards visible. Live: `ufw` rule
`8766/tcp ALLOW 192.168.1.0/24 # Turtle Shell NAS over LAN`, `LISTEN
192.168.1.8:8766`, anonymous `/api/fs/list?area=nas` → 401, owner cookie + CSRF →
200, and switching off closes the socket and removes the rule.

## Blinking cursor and selectable terminal text, 2026-12-02 — implemented and released in v0.3.12

Owner request: a blinking terminal cursor, and mouse/touch selection of terminal
text so it can be copied or deleted.

The reported symptom was cosmetic; the cause was not. xterm.js builds part of its
stylesheet at runtime with `document.createElement('style')`, and the dashboard
CSP is `style-src 'self'`, so the browser refused every rule in it. That sheet is
where the cursor block, the blink keyframes, the ANSI palette, the monospace
family and the selection background live — the terminal had been painting text
with **no cursor at all**, no colours, the wrong font, and an invisible selection
since the page was first built. Nothing could blink because there was no block to
blink.

- `web/static/terminal.js`: `mirrorSheet()` copies each runtime `<style>` into a
  constructed `CSSStyleSheet` and adopts it through
  `document.adoptedStyleSheets`, which `style-src` does not cover. A
  `MutationObserver` watches the surface for new sheets and for rewrites (the
  theme sheet is regenerated on every palette change), so the mirror stays
  current without touching the vendored file. A CSP nonce was rejected as the
  fix: it would have required patching xterm's own sheet creation, and
  `/dev/urandom`-derived nonces have to be threaded to a script that the vendored
  bundle does not expose. `'unsafe-inline'` was never an option.
- Cursor theme: `cursorAccent: '#101916'` so the glyph under the block stays
  readable, `selectionBackground: '#3f6b2c'` and
  `selectionInactiveBackground: '#33403a'` — opaque, because a translucent wash
  over the dark background reads as grey rather than as selected.
- Selection (`web/static/terminal.js`): `cellFromPoint()` maps a pointer to a
  cell from the rendered row geometry; a 380 ms long press selects the word
  under the finger, dragging extends it cell by cell, `pointermove` before the
  timer fires cancels the press so scrolling still works, and a tap after the
  selection drops it. `setSelection()` converts viewport rows to **buffer** rows
  (`buffer.active.viewportY`): `term.select()` speaks buffer coordinates, and
  passing viewport rows selected text that was scrolled out of sight — the
  toolbar appeared while the highlight did not.
- A floating `.selection-bar` (Copy / Paste / All / Clear) is appended to the
  terminal shell, clamped inside the panel and the viewport, pinned to the top
  edge when the selection starts above the visible rows, and 36 px tall per
  button. macOS-style but built from the dashboard's own tokens; no dependency.
- Regression I caused and fixed in the same pass: the new tap-to-clear handler
  fired on the `click` that follows the drag that made the selection, so a
  finished mouse drag wiped its own highlight. A 350 ms guard on
  `pointerup`-created selections keeps the highlight.

Verification: `make check` exit 0 (57 Rust, 189 Python, clippy+fmt clean),
`node tests/e2e/run.mjs` 32 passed, `TS_E2E_BACKEND=rust node tests/e2e/run.mjs`
32 passed. The terminal browser contract now asserts a rendered cursor block with
a non-`none` animation, a non-transparent cursor colour, a monospace family and a
non-transparent selection block, plus the four toolbar actions and Clear hiding
it. Measured live: cursor alternates `rgb(164, 206, 120)` ↔ transparent on the
1 s step-end animation; ANSI `\e[31m` resolves to `rgb(219, 133, 133)`; a
250 px selection block paints `rgb(63, 107, 44)`; the toolbar stays inside the
shell at both 1440×900 and 390×844.

## Why the Apps tab went empty, 2026-12-09 — implemented

The owner reported the Apps tab rendering nothing. It was not the shell: one
registry entry carried a 225 character description, over the documented 160
limit, and `validate_apps` rejects the whole document for any violation. The
tab then showed a fixed sentence — "Application configuration is unavailable or
invalid." — with no entry and no field named, so the only way to find it was to
read the rules in the source.

- Both backends now reject with a message that names the entry and the rule:
  `` `OR — remote editor` has a 225 character description; the limit is 160. ``
  The Rust `validate_apps` returns `Result<Vec<Value>, String>`, `collect_apps`
  puts that string in `reason`, and a rejected add/update answers
  `{"error": <reason>}` so the form under Settings shows what to fix. The
  reference server does the same, and keeps the generic sentence only for a file
  that is not JSON at all, where naming a field would be a guess.
- The host's registry was repaired by shortening that one description to 152
  characters; the previous file is at `/tmp/apps.json.before-2026-12-09`.
- Found while fixing it: the auto-prune added on 2026-12-08 never ran. Its guard
  matched the installer's own process (`pgrep -f install-single-user\.sh`), so
  every install printed "an install is running" and kept every release tree. The
  installer now marks itself with a pid file in the state directory, the prune
  calls back with `--from-installer`, and a stale pid file is ignored once its
  process is gone. A command-line match also hit unrelated shells that merely
  named the script, which is why it is a pid file and not a smarter `pgrep`.
- `vpn_apps`' relay fixture picked a free port by binding and dropping it, so a
  parallel test thread could claim the port in the gap and fail the suite
  intermittently (seen once here). It now retries with a fresh port.

## Host disk growth, 2026-12-08 — implemented

Repeated installs and release builds grew the host without any bound, and the
owner asked for the stale part to be reclaimed.

- **99 release trees, 1.1 GB, one used.** `deploy/install-single-user.sh` writes
  a complete 13 MB tree per run and never removed an old one; only `current`
  was ever executed. `tools/prune-host-state.sh` keeps the tree `current`
  resolves to plus the newest `--keep N` (default 3, which is what a rollback
  needs) and deletes the rest, and the installer now calls it at the end with
  `--keep-tmp` so an install never discards the residue of the build it ships.
- **The build residue is per-run evidence, not repository content.** Extracted
  packages (`dist/install`, `dist/local-*`, `dist/release`), the per-run audit
  output and the fetched RustSec clone, plus the `/tmp` package extractions and
  `/var/tmp` native-check staging directories, are all regenerated by the next
  release; the script removes them. It refuses to run while an install is in
  progress, because a release directory appears before `current` is repointed.
- A `/var/tmp` staging tree is created by a sudo run and is entirely
  root-owned, so the script tries an ordinary removal and falls back to `sudo`
  only for the paths that need it.

Measured on this host: `~/.local/lib/turtle-shell/releases` 1.1 GB → 45 MB (99 →
4 trees), `/tmp` 747 MB → 71 MB, `/var/tmp` turtle staging 203 MB → 0. Nothing a
running service reads was touched: the dashboard kept answering `/api/health`
and `/api/build` throughout, and `current` never moved.

## Deploy reachability and the shell refresh, 2026-12-08 — implemented

Owner report after the 0.3.20 install: the harness could not be opened through
Turtle Shell, the VPN trusted path did not work, Vietnamese typing tore
characters apart again, the DSH card lost its start/stop/restart buttons, and
installing must stop taking DeepSeek Harness down.

- **The harness opened a blank page from anywhere but loopback.** The fallback
  for `STATIC_DIR` was the checkout the binary was compiled in. That path exists
  on the build host and nowhere else, so the packaged binary answered "Static
  files unavailable" and exited. It now resolves `STATIC_DIR`, then `web/static`
  beside the executable (the release layout ships `bin/` and `web/` as
  siblings), then the checkout. This is also why the fresh-machine browser lane
  could not start the published binary it downloaded.
- **The shipped CSS fix never reached an open tab.** `sw.js` decided "is this a
  new deploy?" by fetching `/` and comparing bytes. HTML only changes when the
  markup does, and the IME preedit fix touched only `style.css`, so the worker
  kept serving the previous shell for as long as the browser kept it: the fix
  was live on disk and invisible in the browser, which reads exactly like a
  regression. `/api/build` now publishes a stamp derived from the precached
  files (both backends), the worker records it at install and compares it, and
  the cache name moved to `ts-shell-v8`.
- **A file cached on first use never moved that stamp.** `terminal.js` and the
  xterm bundle are fetched when the terminal is opened, not precached, so a
  release that changed only them left `/api/build` identical: the worker never
  refreshed and served the old terminal for as long as the browser kept the
  cache — the 2026-12-13 keyboard-correction fix would have looked reverted the
  same way the CSS fix did. The stamp now covers every file under the static
  root (both backends), a deploy refresh deletes the entries the precache list
  does not own, and the cache name moved to `ts-shell-v9`.
- **Installing restarted the harness.** The single-user installer treated
  `dsh.service` and `opencode-web.service` as pre-rename leftovers and ran
  `disable --now` on them, then started them again at the end. They are the
  units the script writes. Only `ts-helper`/`ts-dsh`/`ts-opencode` are retired
  now, and a unit whose port is already served is enabled and left untouched —
  neither stopped nor restarted. The rollback path no longer disables them
  either.

## Local release lane, 2026-12-08 — implemented

Owner decision: releases are built and published from this Debian host from now
on. CI stops being a build lane and keeps only a fast fresh-machine mechanisms
check. The reason is identity, not speed: the artifact the owner runs should be
the artifact that was compiled here, and a second build path only creates a
second set of bytes to explain.

- `tools/release-local.sh VERSION` is the release. It refuses a dirty tree or a
  non-`main` branch, runs `make check`, compiles with the pinned toolchain,
  smokes the HTTP boundary, audits the locked graph with
  `tools/release-audit.py`, runs the package-lifecycle fixtures, builds the
  `.deb` twice and compares the bytes, runs Lintian, writes honest notes, then
  tags and publishes. `--dry-run` stops before the tag.
- `tools/verify-release.py` is the independent check of a published or local
  asset set: completeness, package checksum, an audit `status: pass` bound to
  this `Cargo.lock`, tag/version agreement, the dashboard UI inside the package,
  and a `SOURCE.txt` naming a full commit and the local build path. It rebuilds
  nothing.
- `.github/workflows/ci.yml` no longer installs a toolchain or compiles
  anything: `framework`, `python-mechanisms`, `browser-mechanisms` and
  `secret-scan`, with the aggregate still named `release-gate` because the
  `main-safety` ruleset requires that status context. `make` gained the split
  `lint-python`, `test-python`, `test-package`, `lint-rust`, `test-rust`,
  `build-release` and `release` targets so CI calls exactly the lanes that need
  no compiler.
- The Rust browser lane takes `TS_E2E_BINARY`, so it can run the published
  `.deb` binary on a clean runner instead of `cargo build`. With no published
  artifact the lane reports UNVERIFIED rather than passing on a fake build.
- `.github/workflows/release.yml` became a guard: it downloads the published
  assets and runs the verifier. A tag can no longer publish bytes that CI built,
  because CI does not build.
- Accepted cost: the `.deb` now declares the libc floor of the build host.
  Debian trixie produces `libc6 (>= 2.39)`, so
  `tools/release-local.sh` compares the floor with the previous release and
  refuses to raise it unless `--allow-newer-glibc` is passed. 0.3.20 already
  shipped `2.39`, so this release does not narrow compatibility further.

## DSH reachability and the IME preedit, 2026-12-08 — implemented

Owner report after the 0.3.20 install: the harness could no longer be opened
through Turtle Shell, the VPN trusted path did not work, the Vietnamese typing
tearing was back, and the DSH card had lost its start/stop/restart buttons.

- **The buttons.** `scan_units()` walked `USER_UNIT_DIRS` for its user scope,
  and that list holds only the distribution's unit directories — never
  `$HOME/.config/systemd/user`, where every single-user unit lives. No unit
  meant `unit: null` in `/api/apps`, and the card renders its buttons only when
  a unit is known. The owner unit directory is now part of the search path the
  port scan already used (`user_unit_dirs()`), so `dsh.service` and
  `opencode-web.service` resolve again. Regression test:
  `the_owner_unit_directory_is_scanned_for_units`.
- **The trusted path.** DSH refuses any request whose `Origin` and `Host` do not
  name the authority it was launched for, and the DSH tunnel port was a raw byte
  pump, so the page loaded and every RPC answered 403. That port now goes
  through `native_proxy::bridge`, which rewrites exactly those two headers,
  keeps the browser's cookie, hands a bare landing request its published token,
  and stops parsing once an upgrade handshake passes so the mux socket tunnels
  as frames. A first version rewrote only the first request of a connection;
  the browser reuses one keep-alive connection, so it still 403'd. Measured
  through `10.8.0.1:3080`: shell 185 chars with no failed API call and the
  `remote.mux` socket open, where before it was 171 chars with every POST 403.
- **The typing.** Not `IUTF8`, which is still set and still verified live. xterm
  paints the in-progress preedit into `.composition-view`, and that element
  inherited the page font (Inter 14px) instead of the grid's (13px monospace),
  so a Vietnamese preedit measured wider than the cells it covered and shifted
  the moment it committed. The overlay now measures 7.83 px per character,
  exactly one grid cell.

## Vietnamese line editing and continuous terminal scrolling, 2026-12-02 — implemented and released in v0.3.12

Owner report: typing Vietnamese with a Telex-style IME tore the characters
apart, and vertical scrolling still did not feel smooth.

Both were real, and neither was a browser quirk.

- **Tearing (`crates/server/src/terminal.rs`).** `openpty()` returns the default
  termios, which does not set `IUTF8`. Without it the kernel's line discipline
  treats the line as bytes, so one Backspace removes one byte of a multi-byte
  character: `tiếng` — 5 characters, 7 bytes — loses half of `ế`, the buffer holds
  an invalid UTF-8 fragment, and the cell renders a replacement glyph in the
  wrong column. `set_utf8_input()` sets `IUTF8` on the slave before `exec`;
  `stty -a` now reports `iutf8` instead of `-iutf8`. The regression test
  `the_terminal_erases_multibyte_characters_as_whole_units` fails with the exact
  `-iutf8` output when the flag is removed, which is how the cause was confirmed
  rather than assumed.
- **Scrolling (`web/static/terminal.js`).** Two separate faults. xterm moves one
  whole row per wheel event, so a notch jumped and a glide stepped; the wheel is
  now taken in the capture phase (xterm's own listener is stopped, so the two
  cannot compound), translated from pixels to a sub-row position and eased over
  150 ms, then rested on an exact row — a leftover fraction clips the last line
  and puts the cursor half a row off the buffer. Touch was worse: `touch-action:
  pan-y` let the browser claim the pan, so `pointermove` stopped arriving after
  the first move and the finger scrolled nothing. The surface is now
  `touch-action: none`, a drag moves the buffer directly, and a flick coasts for
  ~220 ms of travel while a finger that pauses before lifting does not.
- Regressions I caused and fixed in the same pass: `restScroll()` snapping to a
  stale `scrollTarget` (0 on the first frame) threw the view to the top of the
  scrollback on any resize — caught by the browser contract, not by inspection;
  and `term.onScroll` re-entering `restScroll()` fought the buffer.

Verification: `make check` exit 0 (58 Rust, 137 Python, clippy+fmt clean),
`node tests/e2e/run.mjs` 32 passed, `TS_E2E_BACKEND=rust node tests/e2e/run.mjs`
32 passed. Live measurements on the deployed release: two Backspaces over
`tiếng` leave `tiế`, `Control+U` clears the line, `Control+W` removes one word;
a 100 px wheel notch moves 6 rows with a sub-row transform during the move and
`transform: none` at rest; both directions return to the bottom; a 220 px touch
drag moves 12.9 rows with ~0 drift after release, and a 120 px flick keeps moving
after the finger lifts. The browser contract asserts the eased move, the exact
rest position and the round trip.

## Graphics rows contained after 0.3.12, 2026-12-02 — implemented and released in v0.3.13

The owner reported that the four Graphics engine bars overflowed their panel.
Two defects met: each row was a grid with fixed floors
(`minmax(90px,1fr) minmax(70px,2fr) 38px`) that add up to 222 px with gaps, and
between 701 and 1100 px the detail area still asked for three columns, leaving
the Graphics panel about 180 px. The row now uses `minmax(0,1.3fr)`,
`minmax(40px,1fr)` and `auto`, the name ellipsizes with the full text in
`title`, and the detail area collapses to two columns with Machine on its own
row below 1100 px. Measured with four engines at 1440/1280/1100/900/820/740/700/390 px:
zero parts outside any row, zero horizontal document overflow. The contract
`graphics engine rows stay inside their panel at every width` in
`tests/e2e/ux.spec.mjs` fails on the old rule (10 escaping parts) and passes on
the new one. Gates: 58 Rust tests, 137 Python tests, 33 browser tests on both
backends, clippy and rustfmt clean.

## Terminal scroll follows the gesture instead of re-easing each notch, 2026-12-02 — implemented and released in v0.3.13

Second owner report on the same subject: fast scrolling was fine, a **slow**
wheel or drag felt jerky. The 0.3.12 ease was still there; the problem was its
restart policy, not its duration.

A slow trackpad sends a notch every 30-60 ms, far shorter than one 150 ms eased
move. Each notch restarted the ease from the *resting row* (`scrollFrom =
viewportY`), so the previous move's tail was thrown away and the visible speed
dropped to zero between notches — moved, stalled, moved. `web/static/terminal.js`
now runs a target follower instead of per-notch eases: `glideTo()` only moves the
target, and one animation frame loop approaches it with
`1 - exp(-dt / 70 ms)`, so a run of notches keeps one speed, the approach is
frame-rate independent, and the settle rounds to a whole row once. The touch drag
had the same flaw in a different place — it re-derived its position from
`viewportY`, always a whole row, dropping the sub-row remainder on every move —
and now accumulates its own float position.

Measured with a synthetic wheel stream (same page, same scrollback), four
cadences, coefficient of variation of the per-frame speed:

| notch / gap | before | after |
| --- | --- | --- |
| 18 px / 45 ms | 0.75 | 0.34 |
| 10 px / 30 ms | 3.00 (40 jump frames) | 0.30 |
| 6 px / 25 ms | 0.58 (39 stall frames) | 0.23 |
| 30 px / 60 ms | 0.89 (13 jump frames) | 0.41 |

A slow drag on a touch viewport advanced 12.0 rows over 60 moves with a 3.0 px
median step after the fix, against 2.6 rows with a median of 17 px and a 172 px
single-frame jump before it. The browser contract `terminal opens xterm…` in
`tests/e2e/ux.spec.mjs` now drives a 40-notch slow stream and fails on the 0.3.12
code with 33 stalled frames out of 73 (limit 11).

## Terminal scrolling matches the Storage list, 2026-12-02 — implemented and released in v0.3.13

Third owner report: the terminal still did not feel smooth, and the reference is
explicit — the Storage list. That is the right reference: `div.file-scroll` is a
plain `overflow:auto` container, so the browser applies each wheel delta in the
same frame and the content never lags the input.

The previous fix kept an animated follower (`1 - exp(-dt / 70 ms)`), which is
continuous but still **animated**: one 10 px notch was spread over roughly 200 ms
of frames, so the view trailed the wheel and 40 notches produced 72 moving frames
where a native list produces about 40. Continuous is not the same as direct.

`web/static/terminal.js` now separates the two jobs:

- Wheel and drag are **immediate** (`scrollBy()`): the position is updated and
  drawn in the frame the event arrives, exactly like a native scroller. The
  sub-row remainder is kept in `scrollPosition` instead of being rounded back to
  a whole row between events.
- Only a **flick** still animates (`glideTo()`), because the finger is gone by
  then; the same exponential approach is used there.
- The snap back to a whole row moved from "end of every notch" to a 140 ms idle
  timer (`scheduleRest()`), which is what keeps the grid aligned without visibly
  quantising the motion, and it declines to fire while a coast is still running.
- `restScroll()` now snaps only a position this file is holding; with no gesture
  in flight the buffer is the truth. Snapping to a stale `scrollPosition` threw
  the view to the top of the scrollback on any resize — the browser contract
  caught it (expected 377, got 0) before it shipped.

Measured on the same synthetic 40 × 10 px wheel stream used for the previous
comparison, against the Storage container itself:

| surface | moving frames | median step | CV of step | stalls |
| --- | --- | --- | --- | --- |
| Storage `div.file-scroll` | 39 | 10.0 px | 0.00 | 0 |
| Terminal before | 72 | ~5 px | 0.28 | 4 |
| Terminal now | 40 | 10.0 px | 0.09 | 0 |

The browser contract in `tests/e2e/ux.spec.mjs` now asserts the native
behaviour: at most 48 moving frames for 40 notches (the animated version fails
with 72), one direction throughout, max/median step ratio below 1.35, and a
single notch that has moved by more than 1.5 px in its first frame and no
further afterwards.

## Continuous terminal scrolling, Home shortcuts and Cockpit removed, 2026-12-02 — implemented and released in v0.3.13

Fourth owner report: "scrolling của terminal vẫn hơi giật, chưa mượt, nó bị giật
lên giật xuống mức độ nhẹ khi scroll chậm", plus two removals — the four shortcut
cards on Home, and Cockpit in the app tab.

**Two reports, one cause.** The first was "nó bị giật lên giật xuống mức độ nhẹ
khi scroll chậm"; the fix for that shipped whole-row scrolling, and the second
report rejected it: "nó bị nhích từng bậc chứ không liên tiếp". Both symptoms come
from the same anchor bug, and the fix for the first one had removed the wrong
thing.

xterm scrolls whole rows — `scrollToLine` takes an integer and the row elements
are repainted one animation frame later — so a `translateY` on the grid is the
only way to get sub-row motion. The original code computed that offset from
`floor(position)`, the row it **intended** to show. When a frame lands late, the
painted rows are still on the previous row, so the offset was drawn over rows that
were one behind: the content stepped back a full row and snapped forward. That
reversal is the judder, and six orderings of the two writes did not remove it
(shift before the row change, shift painted from `term.onRender`, shift deferred to
a `requestAnimationFrame` registered after `scrollToLine`, the negative remainder,
a ceiling-based mapping, and the renderer's own cell height in place of
`clientHeight / rows`, 18.38 vs 18 at 1.25×) — because the ordering was never the
problem.

Anchoring the offset to `buffer.viewportY`, the row actually painted, does remove
it, and `term.onRender` re-issues the row change until the viewport catches up
before painting the remainder. A fraction outside one row paints no offset rather
than a lie. Measured from painted DOM over 30 notches: 0 reversals at device pixel
ratios 1, 1.25 and 2, every step exactly the 10 px asked for, resting on
`translateY(-6px)` of an 18 px row. Rounding to a whole row at rest is itself a
backwards jump up to half a row, so the view now rests on a fraction, like a
native list; that rounding was the last source of judder.

The contract in `tests/e2e/ux.spec.mjs` asserts what the owner asked for: 30 equal
notches never move backwards, every painted step is the wheel's own distance and
strictly smaller than a row, and the travel is the full notch distance. Verified
inverted — with the `translateY` removed it fails with `Expected: < 16, Received:
18`, which is exactly one row per notch.

**Removals.** The four `<a>` shortcut cards on Home repeated tabs that already
exist in the sidebar, and Cockpit is uninstalled. `web/static/index.html` lost the
`<nav class="home-actions">` block, the two Cockpit links on Services/Processes
and the Settings Cockpit row; `web/static/app.js` stopped requesting
`/api/cockpit` (`operationsFor` no longer lists it), lost `renderCockpit()` and its
two call sites — the second, inside the sign-out handler, was caught by the
terminal browser test as `renderCockpit is not defined`. All `.home-actions` rules
were deleted from both stylesheets. The Services subtitle now reads
"Inspect here · start or stop in Applications". The `/api/cockpit` backend
endpoint remains (it is covered by its own tests) but nothing polls it, and
`tests/e2e/product.spec.mjs` asserts that no page does.

The Cockpit card the owner still saw was **not** markup: it was a registry row.
`~/.local/share/turtle-shell/apps.json` still held seven entries including
`Cockpit Files → http://127.0.0.1:9090/system/files`, and the page renders whatever
the registry contains. Removed from the registry (backup kept), leaving six; the
deployed build now shows six cards, five with start/stop/restart, one
`.app-no-service`, and no "Cockpit" text anywhere.

**Removals.** The four `<a>` shortcut cards on Home repeated tabs that already
exist in the sidebar, and Cockpit is uninstalled. `web/static/index.html` lost the
`<nav class="home-actions">` block, the two Cockpit links on Services/Processes
and the Settings Cockpit row; `web/static/app.js` stopped requesting
`/api/cockpit` (`operationsFor` no longer lists it), lost `renderCockpit()` and its
two call sites — the second, inside the sign-out handler, was caught by the
terminal browser test as `renderCockpit is not defined`. All `.home-actions` rules
were deleted from both stylesheets. The Services subtitle now reads
"Inspect here · start or stop in Applications". The `/api/cockpit` backend
endpoint remains (it is covered by its own tests) but nothing polls it, and
`tests/e2e/product.spec.mjs` asserts that no page does.

Verification: 58 Rust tests, 137 Python tests, `node tests/e2e/run.mjs` 33 passed,
`TS_E2E_BACKEND=rust node tests/e2e/run.mjs` 33 passed, `tools/check-framework.py`
OK.

## Installable app, 0 KB reloads and lower idle cost, 2026-12-03 — implemented and released in v0.3.14

Owner request: make the dashboard smooth on a phone, spend less of the device's
CPU, RAM and battery, and above all stop spending 4G data on every reload — with
one hard constraint, **no Redis**, because the backend already keeps its bounded
caches in process and adding a dependency to save bytes would cost more than it
saves.

The measured starting point was that a reload re-downloaded the whole shell. The
work splits into three parts, and the ownership of each is different:

- **Installable app and offline shell** — `web/static/manifest.webmanifest`,
  `web/static/sw.js` and `web/static/pwa.js`, all hand-written. This project has
  no bundler (`package.json` has no `dependencies`, the shell is plain scripts,
  and `docs/UX.md` keeps it that way), so `vite-plugin-pwa` and `next-pwa` do not
  apply: both are plugins for build systems this tree does not have. The worker
  precaches eleven entries (`/`, three stylesheets, `app.js`, `navigation.js`,
  `product.js`, `pwa.js`, `branding.webp`, `favicon.svg`, the manifest), answers
  every navigation from that cache, and serves any other same-origin GET
  cache-first while filling on a miss. `/api/**` is never cached or intercepted:
  a stale metric or file listing would be a lie, and every answer belongs to a
  signed-in session. A deploy needs no manual step — the worker re-checks `/` in
  the background at most every five minutes, compares bytes, refetches the shell
  when the HTML changed, and asks open pages to reload once; `activate` deletes
  every cache whose name is not the current `ts-shell-v1`, and registration asks
  `updateViaCache: 'none'`. xterm.js (488 KB raw) is deliberately not precached:
  the Terminal route loads it on demand, after which the cache-first path keeps it.
- **Bandwidth** — `CompressionLayer` in `crates/server/src/api.rs` serves Brotli
  or gzip at `CompressionLevel::Precise(9)`, with `application/octet-stream` and
  `application/zip` excluded so an owner download is never re-encoded (its size,
  range and checksum are the contract). Static files carry `Cache-Control:
  no-cache` plus `ServeDir`'s strong ETag, so a reload is a conditional request
  that answers `304` with no body. The reference `web/app.py` offers the same
  no-cache + ETag + gzip contract from the standard library. Measured on the
  repository shell: 194 224 B raw → 53 771 B Brotli, a 72.3% saving; the packaged
  and minified shell 158 988 B → 46 479 B. `tools/minify-web-assets.mjs` minifies
  only the packaged copy during `tools/build-deb.sh`; the repository keeps
  readable sources, and a missing `terser` leaves the files untouched instead of
  failing the build.
- **Device cost** — `web/static/app.js` now stops every interval when the tab is
  hidden and restarts on `visibilitychange`, and coalesces the route-change,
  sign-in and shown-tab triggers into one microtask so three identical requests
  become one. `loadPrivateServicePorts()` keeps an in-flight promise and a 30 s
  freshness window for the same reason. Images use `<picture>` with a WebP source
  and a PNG fallback (`branding.webp`, 4 496 B against a much larger PNG).

**A regression this introduced, and its fix.** Wrapping the sidebar logo in
`<picture>` put an element between the `<img>` and its text fallback, so the
adjacent-sibling rule that hid the fallback stopped matching and a green dot
appeared beside the logo. The owner caught it; `web/static/style.css` now matches
`.brand picture+.brand-fallback`, and `tests/e2e/dashboard.spec.mjs` asserts the
computed `display` of the fallback rather than only the image's `src`, which is
the check that would have caught it the first time.

Verification on this host: `make check` green — 139 Python tests, Rust format,
Clippy with `-D warnings`, 59 Rust tests; browser lanes 33 passed (Python) and 38
passed (Rust, which additionally runs `pwa.spec.mjs`); `PERFORMANCE_BUDGET=PASS`
(peak RSS 17 457 152 B, health p95 1.37 ms, dashboard p95 2.24 ms). Live check on
the deployed release: `/branding.webp` answers 200 `image/webp`, and the fallback
glyph measures `display: none`, width 0.

**A gate finding this surfaced, and its fix.** The first CI run of the pull
request failed `package-lifecycle`, and the cause was not the feature work:
`brotli` (which `compression-br` adds) depends on `alloc-stdlib 0.2.4`, a crate
that declares `BSD-3-Clause` but publishes no license text in its tarball — no
version has one, 0.2.4 and 0.3.0 both ship only `README.md`. `tools/release-audit.py`
refuses to publish a crate whose upstream notice it cannot collect, and it is
right to. Three ways out were considered and rejected: dropping Brotli for zstd
(measured 2.4 KB larger on the shell, and Brotli beats it on the one file that
matters most, `xterm.js` 109 223 B against zstd's larger output), deleting the
check (it is what stops the next crate that forgets its license), and an
unscoped allowlist (same problem, later). The tool now carries a
`MIRRORED_LICENSE_TEXTS` map whose entries name one crate, the exact expression
the mirror is valid for, and a vendored document under `tools/license-mirrors/`;
a mismatch of either fails the gate again. The text for `alloc-stdlib` is the
BSD-3-Clause file from `alloc-no-stdlib 2.0.4`, the same Dropbox repository and
author, copied verbatim — `diff` against the local crate is empty. Audit after
the change: `components: 167, vulnerabilities: 0, warnings: 0, status: pass`.

A second, smaller finding: `pin-project-lite 0.2.17` was yanked on crates.io the
same day, so the lockfile moved to `0.2.19`, the first release that is not
yanked. Both changes are in the same pull request as the feature.


Known limit: a Service Worker only registers on a secure origin or localhost, so
`http://10.8.0.1:8765` gets the dashboard without the offline shell. `pwa.js`
skips registration there instead of failing visibly; the phone needs HTTPS for
the full installable experience.

## Publication of 0.3.14, 2026-12-03

`v0.3.14` publishes the installable app shell: the hand-written worker and
manifest, cache-first reloads that transfer no body, the ETag/`no-store` cache
policy, Brotli/gzip, the hidden-tab timer stop and the coalesced fetches, and the
fix for the fallback glyph that the `<picture>` wrapper had uncovered.

The gate behaved exactly as designed and rejected the first attempt twice, both
times for reasons outside the feature work. `pin-project-lite 0.2.17` had been
yanked upstream that day, and `alloc-stdlib 0.2.4` — brotli's dependency —
declares `BSD-3-Clause` but publishes no license document in any version. The
lockfile moved to `0.2.19`, and `tools/release-audit.py` gained a
`MIRRORED_LICENSE_TEXTS` map that names one crate, the expression the mirror is
valid for and a vendored upstream document, so a different license or a missing
file fails the gate again. The mirror is the BSD-3-Clause text from
`alloc-no-stdlib 2.0.4`, same Dropbox repository, copied verbatim.

Publication followed the same path as 0.3.13 because `main-safety` still requires
`release-gate`: commits went to `release/pwa-offline-shell`, pull request #18, and
only the merge commit `d294a898` was tagged. All sixteen checks passed on both
runs of the branch — the two extra runs are the failed audit attempts above — and
Release run `47021214295` succeeded through `gates`, `package` and `publish`.
`turtle-shell_0.3.14_amd64.deb` (4125484 B, SHA-256
`f67a8511811966da3186f0b05f2cb5562095a1ab9879d1ccaab21378e2416588`) was published
with its `.sha256`, SBOM (167 components, 200 locked dependencies), licence
bundle, `report.json`, `SOURCE.txt` and `ts-install.sh`. The published audit
report reads `status: pass`, zero vulnerabilities and zero warnings; the package
was built twice under `SOURCE_DATE_EPOCH` and the hashes compared.

The Debian host runs the same source: `/home/huou07/.local/lib/turtle-shell/current`
was repointed to `releases/20261203-020930` and both user units were restarted, so
the deployed shell and the tagged tree are the same CSS, worker and manifest.

## Publication of 0.3.13, 2026-12-02

`v0.3.13` publishes four follow-ups to 0.3.12, all reported by the owner on the
same day: the Graphics engine rows overflowing their panel, and three successive
terminal-scroll reports that ended with continuous, paint-anchored scrolling; the
four Home shortcut cards and every Cockpit reference were removed, and the
Cockpit card that survived that removal turned out to be a registry row rather
than markup.

The publication went through the same gate as 0.3.12: the `main-safety` ruleset
still requires the `release-gate` check, so the commit went to a branch, pull
request #16, and only the merge commit `713c9c6a` was tagged. All sixteen checks
passed, the Release run `46888892326` succeeded through `gates`, `package` and
`publish`, and `turtle-shell_0.3.13_amd64.deb` (3443474 B) was published with its
`.sha256`, SBOM, licence bundle, `report.json` and `ts-install.sh`. The package is
built twice under `SOURCE_DATE_EPOCH` and compared, `cargo-audit` reports zero
vulnerabilities, Lintian passes with `--fail-on error`, and the publish job is
reachable only from a `v*` tag.

## Publication of 0.3.12, 2026-12-02

The owner lifted the local-only scope and asked for the work to be pushed and
released. `main` is protected by the `main-safety` ruleset, whose required
`release-gate` check cannot be satisfied by a direct push, so the eight commits
went up as `release/dashboard-ux-2026-12-02`, PR #14 passed every job, and the
merge landed as `44f1c5df`. Tag `v0.3.12` then ran the release workflow: gates,
audit, a package built twice with matching hashes, Lintian clean, and the publish
job created [the release](https://github.com/huou07/turtle-shell/releases/tag/v0.3.12)
with the `.deb`, SBOM, licence bundle, audit report and `SOURCE.txt`.

Three defects were found by CI rather than locally and fixed before the merge:
`places("nas")` depended on a NAS directory that only exists on this host, the
services page stopped polling `/api/cockpit` so its two links stayed hidden, and
`.quick-links` selectors outlived the Home markup that had been renamed to
`.home-actions`.

## Owner language for reports, 2026-12-02 — recorded in the working guide

The owner is a Vietnamese speaker and does not read Chinese; every report, reply
and review answer addressed to them is written in Vietnamese (English when they
write in English), while product copy and repository docs stay in English. The
rule lives in [WORKING](WORKING.md) so it is not re-litigated per task.

## Agent isolation, Credential Guard and the lab removed, 2026-12-01 — implemented, merged in #12

The owner removed the remaining agent/permission machinery and then the
detection half, keeping only the DSH-over-VPN launch convenience.

- Rust: `guard.rs`, `scan.rs`, `sandbox.rs`, `sensitive.rs` and `redact.rs` are
  deleted, along with the `worker` subcommand, `/api/control/*` and
  `/api/security/*`. The helper keeps PAM authentication and relay/VPN-app/login
  dispatch and refuses everything else.
- An unknown `/api/*` path now answers 404 through an explicit catch-all instead
  of falling through to `ServeDir`, which had returned 405 for a removed POST and
  the SPA shell for an unknown GET.
- Units launch each app directly: `dsh.service` runs
  `libexec/dsh-dashboard-launcher.py` and `opencode-web.service` runs
  `opencode web --hostname 127.0.0.1 --port 4097`. The DSH launch handoff
  (`/api/apps/launch`) stays as a DSH-only convenience, not a boundary.
- Removed with it: the Security page and Auto Detect dialog, `web/static/guard.js`,
  `.h07p-dev` (2.6 GB), `ts-harness` and the worker/ACL handling in
  `deploy/package/lifecycle.py` and `postrm`, `tools/security-audit.py`, the
  `security-audit` CI job, `tests/native/guard.py`, and the `ts-isolation` skill.
- Packaging drops `gitleaks` and the wrapper from runtime dependencies; the
  repository secret-scan job keeps its ruleset as CI hygiene.
- Verification: `make check` exit 0 (37 Rust, 135 Python), `npm run test:e2e`
  25 passed, `tools/check-framework.py` OK, and main CI run 46684303290 green
  for every job.

## IPv6-only VPN endpoint, 2026-12-01 — implemented and owner-delivered

VNPT put this uplink behind carrier-grade NAT: the router's WAN address is
`100.117.57.187` inside RFC 6598 `100.64.0.0/10`, the public IPv4 address
(`14.191.93.202` / `14.191.217.248`) belongs to the carrier and differs per
flow, and no inbound IPv4 packet reaches the host. Evidence: a correct Virtual
Server rule for `3478/udp` was installed on the router and external probes still
timed out on all 59 check-host nodes while `tcpdump` and the nft
`iifname "enp0s31f6" udp dport 3478` counter stayed at zero.

IPv6 is delegated and inbound-reachable, so the endpoint moved to it:

- Cloudflare `vpn.an3tocom.space` is AAAA-only (`A_count = 0`). The A record was
  deleted deliberately; with per-flow IPv4 egress it pointed at an address no
  client could reach, and a dual-stack client could hang on it before falling
  back.
- `deploy/network/cloudflare_ddns.py` publishes with a two-source quorum,
  family-pinned echo URLs, and keeps the last published AAAA while the prefix is
  missing instead of blanking it (`result=unchanged`).
- `huou07-ddns.timer` checks every 60 s. Verified self-heal twice by pointing the
  live record at a synthetic address: the next run republished it and the
  authoritative nameserver confirmed.
- The Mac client runs a root LaunchDaemon (`wireguard-go`) instead of the
  WireGuard.app tunnel, because macOS recreates the data-protection keychain at
  boot and the app's tunnel definition cannot be restored over SSH. It waits for
  an IPv6 default route, brings `wg0` up, and rebuilds after 4 failed pings.
- `huou07-wg-endpoint.service` rewrites the endpoint wg-easy stores in its own
  database to the hostname once per boot, so a client config generated after a
  prefix change does not dial a stale literal address. Its drop-in orders it
  after `kiri-wg-easy.service`, the unit that actually creates `wg0`.

Both machines were rebooted and the tunnel and services came back unattended:
Debian `boot-check` reported the AAAA, all units active and
`wg:8765=200 4000=200 3080=401 20128=307 14096=401`; the Mac reported
`utun4 10.8.0.3`, a fresh handshake and the same service codes. Limits recorded
in [NETWORK.md](NETWORK.md): no IPv4 reachability at all, and a client toggle is
required when the prefix changes while the host DDNS is unavailable.
