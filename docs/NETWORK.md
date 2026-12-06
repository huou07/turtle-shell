# Remote access network

How the Turtle Shell is reached from a client that is not on the LAN, and why the
topology looks the way it does. The WireGuard endpoint is published as a
**DNS-only AAAA record**; there is no inbound IPv4 path at all.

## Current topology, 2026-12-01

| Hop | Fact |
| --- | --- |
| Uplink | VNPT PPPoE, VLAN 10, MTU 1492, router `iGate GW040-H` at `192.168.1.1` |
| Carrier | RFC 6598 CGNAT: router WAN `100.117.x.x`, next hop `100.117.32.1` |
| Egress IPv4 | pool of `14.191.x.x` addresses, **differs per flow**, not per lease |
| Inbound IPv4 | blocked — no port forward can work because the router owns no public address |
| IPv6 | delegated `/64`, host `2001:ee0:50f1:7780:2288:10ff:fe81:6bde`, inbound reachable |
| Name | `vpn.an3tocom.space` → AAAA only, TTL 60, never proxied (WireGuard is UDP) |

Consequences that are not obvious from the configuration:

- The public IPv4 address the DDNS used to publish was VNPT's, not the router's,
  and each new flow could leave through a different one. An A record was wrong
  for roughly half of all new connections, so it was deleted rather than fixed.
- A proxied record cannot carry WireGuard. `proxied: false` is a functional
  requirement, not a preference.
- A client that resolves both families may try IPv4 first, hang, and never fall
  back to IPv6, which is why the A record is removed instead of left stale.

## Publishing the address

`deploy/network/cloudflare_ddns.py` keeps the AAAA record pointed at the host:

- quorum of two independent echo services before anything is published — a
  wrong address is worse than a stale one;
- every echo URL is pinned to one address family, because a dual-stack host
  answers a generic endpoint over IPv6 and an unpinned IPv4 probe then records
  a NAT64 address;
- IPv6-only by default (`DDNS_IPV6_ONLY=0` opts back in); when it runs in that
  mode it also deletes any stale A record;
- a vanished prefix keeps the last published address (`keeping <addr> until
  IPv6 returns`) instead of blanking the record, so the tunnel recovers on its
  own after a PPPoE flap;
- `--apply` is the only mode that writes; a dry run reports and touches nothing.

`deploy/network/install-ddns.sh` installs it with
`huou07-ddns.timer` (`OnUnitActiveSec=60s`). Sixty seconds is the chosen cadence:
fast enough to follow a prefix change after a power cut, slow enough not to
hammer two echo providers and the Cloudflare API.

`deploy/network/install-wg-endpoint.sh` covers the other half: wg-easy bakes the
endpoint into every client config it generates and keeps that value in its own
SQLite state, so a config downloaded later would dial whatever address was
current at install time. `ts-wg-endpoint.service` rewrites the stored value to
the hostname once per boot. Its drop-in (`10-after-kiri-wg-easy.conf`) orders it
after the unit that actually creates `wg0`, because rewriting before the
interface exists races the container. The report mode is read-only; only
`--apply` writes, and every write is backed up and read back.

The endpoint has no fallback value. `--apply` refuses to run when
`WG_ENDPOINT_HOST` is unset, because the fallback used to be the documentation
placeholder: a unit whose `EnvironmentFile` was missing would write
`vpn.example.com` into the live database, and the read-back check could not tell
that apart from a real record, so every client config regenerated afterwards
dialled a name that does not resolve. The record and endpoint live in
`/etc/turtle-shell/ddns.env` (0600 root); the installer creates it only when it is
absent and never rewrites one that already names this deployment.

The wg-easy state directory keeps its own name, `/var/lib/huou07-wg-easy`,
because the container mounts that path as `/etc/wireguard`: renaming it is a
container change, not a unit rename. `kiri-wg-easy.service`, `huou07-ddns.timer`
and the `-wg-easy-status` collector keep their names for the same reason — each
is either a container identity or a unit whose state a rename would orphan.

## Client side

The Mac runs a root LaunchDaemon with `wireguard-go` rather than the
WireGuard.app tunnel — see [deploy/mac/README.txt](../deploy/mac/README.txt).
The app stores its configuration in the iOS-style data-protection keychain,
which macOS recreates on reboot, and only the sandboxed app may write there, so
the tunnel definition disappears after every reboot and cannot be restored over
SSH. The daemon needs neither the keychain nor a GUI login.

Client behaviour that follows from the design:

- WireGuard resolves the endpoint name once, at handshake time, and keeps the
  result in memory. After a real prefix change the tunnel stays down until the
  client re-resolves — the daemon's 15 s health probe does this automatically by
  rebuilding the tunnel after 4 consecutive ping failures.
- `AllowedIPs = 10.8.0.1/32` routes only the Turtle Shell, so the client's normal
  traffic never enters the tunnel.

## Verifying after a reboot

Nothing is watching after a power cut, so the checks run themselves:

- `deploy/boot-check/verify.sh` writes `/var/log/huou07-boot-check/latest.txt`
  90 s after every boot: uplink addresses, IPv6 egress, published AAAA and A
  count, the Kiri and DDNS units, `wg0` plus its inbound `3478/udp` counter, the
  DDNS state and journal, and every service over loopback and `wg0`.
- `deploy/network/ts-vpn-status` re-checks the whole path on demand from the
  owner account, including the client's own tunnel state.

The inbound counter is the load-bearing number: a handshake in `wg show` only
proves the host sent something, while a non-zero `iifname "enp0s31f6" udp dport
3478` counter proves an unsolicited packet from the Internet arrived.

## Router console

`deploy/router-console/` keeps `login router` working. The firmware rejects the
first form submit of a new browser session and accepts the second one in the
same context, so a saved session (`SESSIONID` + `md5` cookies) is required
rather than a bookmarked login page. The helper refreshes that session and can
report the NAT table and WAN state without the browser.

## What this design does not provide

- No IPv4 reachability. A client on an IPv4-only network cannot connect, and
  that is a property of the uplink, not of this configuration.
- No protection against the carrier changing the delegated `/64` *and* the DDNS
  being down at the same time: the stale record then points at a dead prefix
  until the next successful run.
- The router configuration dump (`/cgi-bin/romfile.cfg`) returns 401, so router
  state is only recoverable page by page.
