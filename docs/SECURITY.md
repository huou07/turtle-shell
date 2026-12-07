# Security contract

## One arrangement: single-user

Turtle Shell runs in exactly one arrangement on this host: **single-user**. Every harness
(the DSH, Codex and OpenCode coding agents), the dashboard and the control helper
all run as the owner account (`huou07`, uid 1000). There are no worker accounts,
no ACL policy layer, no per-harness UID boundary and no broker approval queue.

The managed-worker arrangement that earlier revisions of this document described
(Landlock confinement, `setfacl` policy, `ts-dsh.service`/`ts-opencode.service`
worker units, typed peer-checked IPC, approval-gated broker operations) was
deliberately removed by the owner. Its code is gone: `crates/server/src/broker.rs`,
`crates/server/src/worker_setup.rs`, the `ts-server request|redeem` CLI, the
`/api/setup/workers` endpoints and the ACL half of `crates/server/src/sandbox.rs`
no longer exist. Do not reintroduce worker-isolation claims in docs, UI copy or
acceptance tests without also reintroducing the enforcement code.

Harnesses are ordinary applications. `ts-server` has no `worker` subcommand, no
launcher, no stream redaction and no environment scrubbing: `dsh.service` and
`opencode-web.service` start each application directly, exactly as any other
service on the host would. The one exception is a convenience, not a boundary:
DeepSeek Harness publishes a one-time login URL that a browser cannot derive, so
`deploy/dsh-dashboard-launcher.py` republishes it for the authenticated owner and
`/api/apps/launch` hands it over (`crates/server/src/telemetry.rs`).

## What single-user mode does and does not guarantee

Guaranteed by the control plane:

- Only the owner can authenticate to the dashboard, and only through PAM
  (`crates/server/src/helper.rs` `authenticate()`); the app stores no password.
- Private APIs require a live session row plus a matching `X-TS-CSRF` header and
  an accepted Origin (`crates/server/src/api.rs` `gate()`, `origin_ok()`).
- Sessions are 32 random bytes, stored only as SHA-256, cookie `ts_owner` with
  `HttpOnly; SameSite=Strict; Path=/` and `Secure` when `TS_HTTPS=true`.
- File downloads and previews use identity-bound tickets with a 15-minute TTL,
  bound to the live session and to the exact area, path and kind they were minted
  for (`crates/server/src/api.rs` `ticket()`, `file_ticket()`). A ticket is
  reusable within that window — the preview page needs the same link twice — so it
  is a time-boxed grant, not single use. Terminal tickets are the single-use
  kind: `terminal::redeem()` removes one on the WebSocket upgrade. The general
  owner credential is never placed in a URL.
- Path resolution is descriptor-relative with `O_NOFOLLOW` and rejects `..`
  (`crates/server/src/files.rs`).
- The control socket is owner-only (`0600`) and the helper rejects peers that are
  neither root nor the dashboard account (SO_PEERCRED check in `helper.rs`
  `client()`, admitting root, the account the helper runs as, and the
  `turtle-shell` service account the packaged dashboard uses).

**Not** guaranteed, by design:

- A harness process running as `huou07` can read every file `huou07` can read,
  including `~/.config/turtle-shell/*.env`, `~/.config/litellm/*`,
  `~/.config/omniroute/omniroute.env` and the owner NAS.
- A harness can copy those bytes anywhere it can write. Revocation cannot erase
  copies already made; do not promise retroactive confidentiality.
- There is no privilege separation between the dashboard, the helper and a harness.
  All run as uid 1000, which is also in the `sudo`, `docker` and `render` groups.
  Application containers run under Kiri as uid 1000 explicitly (`--user 1000:1000`)
  because Kiri has no user-namespace mode; a Kiri container started without
  `--user` would run as host root.

The threat model therefore is: trust the owner and the installed control plane;
distrust imported content and any third-party process the owner
runs. Kernel/root compromise and a cooperating owner are out of scope.

## Removed detection and policy surfaces

Credential Guard, Auto Detect, the sensitive-location registry, the redacting
stream filter and the `/api/control/*` and `/api/security/*` endpoints were
removed on 2026-12-01. The owner's reasoning: they detected and reported without
preventing, and their presence implied a protection the same-UID arrangement
cannot provide. Do not reintroduce a guard, scanner, policy editor, approval queue
or enforcement claim without also reintroducing real enforcement, and do not
describe their absence as a regression.

## API and preview boundary

Independent owner authentication, private session storage, CSRF protection and
request authorization are prerequisites for all private APIs. Do not trust local
source IP, the Origin header alone, a workspace parameter or a caller-supplied UID.
The helper checks socket peer identity; the web session carries its own proof.

The listener refuses to bind anything but loopback (`crates/server/src/main.rs`);
device-bound relays are the only way a VPN peer reaches a service, and relays add
no authentication of their own — they forward to the app, and the app authenticates.
Treat any relayed port as a service that must defend itself.

Text previews are escaped and rendered as text. HTML/SVG and other active content
download instead of rendering; images and video use size-bounded, Range-limited
reads with no autoplay. Responses carry `Cache-Control: no-store`,
`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and a strict
same-origin CSP (`crates/server/src/api.rs` `security()`).

## Transport

The dashboard, the control helper and every relay speak plain HTTP. WireGuard
encrypts the tunnel, so the HTTP hop travels inside an encrypted tunnel and no
port is published on any other interface: relays bind `10.8.0.1`, which exists
only on `wg0`, and the dashboard binds `127.0.0.1`.

TLS in front of the tunnel ports was implemented on 2026-11-24 and removed the
same day. Terminating TLS required every client device to trust a private CA
before the browser would stop warning, and the alternative — plain HTTP — was
already encrypted by WireGuard. The cost of the terminator was a trust-store
dependency on each of the owner's devices, not a meaningful security gain
against anyone who cannot already read the tunnel. `TS_HTTPS` therefore stays
unset, and the session cookie travels without `Secure`.

One tunnel port is not a plain relay. DeepSeek Harness rejects any request whose
`Origin` and `Host` do not name the authority it was launched for, and a browser
dialling the tunnel sends the tunnel authority in both, so a raw byte pump left
the page loaded and every API call answered 403. The DSH port therefore goes
through a bridge that rewrites exactly those two headers to the backend's own
loopback authority and forwards everything else — the browser's session cookie
above all — untouched. It adds no credential on the way: the backend still
authenticates every request from the cookie the browser itself minted, and the
bridge authenticates nobody.

The residual risk is explicit: a party that can read decrypted traffic inside
the tunnel (a compromised VPN peer, or code running as the owner on the host)
sees the owner password in clear text. That party is already inside the trust
boundary described above, so this is not a separate privilege escalation.

## Verification

See [VALIDATION.md](VALIDATION.md) for what is actually exercised. Unit tests can
establish API behaviour and file-path handling; they cannot establish isolation,
because there is no isolation to establish in single-user mode.
