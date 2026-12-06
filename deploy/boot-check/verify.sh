#!/bin/bash
# Durable post-boot evidence for the huou07 IPv6-only WireGuard setup.
#
# Runs unattended after every boot. It answers one question: "does the
# Turtle Shell still work through the tunnel the client dials?" — so it records
# the address family actually published, the tunnel's inbound counters, and
# every service over both loopback and wg0. Read-only: it never changes state.
set -u

# The published name comes from the DDNS configuration, never from a literal, so
# a rename does not leave the check verifying a domain nobody dials any more.
RECORD=$(sed -n 's/^DDNS_RECORD=//p' /etc/turtle-shell/ddns.env 2>/dev/null | head -1)
RECORD=${RECORD:-vpn.an3tocom.space}
# Ask the zone for its own authoritative servers instead of hard-coding the pair
# that happened to be assigned when this check was written.
NS=$(dig +short NS "${RECORD#*.}" 2>/dev/null | head -1)
NS=${NS:-barbara.ns.cloudflare.com}

OUT=/var/log/huou07-boot-check
mkdir -p "$OUT"
STAMP=$(date '+%Y%m%d-%H%M%S')
R="$OUT/latest.txt"

{
  echo "=== huou07 post-boot check $(date -Is) ==="
  echo "uptime: $(uptime -p)  (booted $(date -d "@$(( $(date +%s) - $(cut -d. -f1 /proc/uptime) ))" '+%F %T'))"
  echo "boot_id: $(cat /proc/sys/kernel/random/boot_id)"
  echo "kernel: $(uname -r)"
  echo

  echo "-- uplink --"
  ip -br addr show enp0s31f6 2>&1
  ip -6 route show default 2>&1 | head -2
  echo "ipv6_egress: $(curl -s -m 8 -6 https://ipv6.icanhazip.com 2>&1 | head -1)"
  echo

  echo "-- dns --"
  echo "AAAA: $(dig +short AAAA "$RECORD" @"$NS" 2>&1 | head -1)"
  echo "A_count: $(dig +short A "$RECORD" @"$NS" 2>/dev/null | wc -l)"
  for r in 1.1.1.1 8.8.8.8; do
    echo "  $r AAAA=$(dig +short AAAA "$RECORD" @$r 2>/dev/null | head -1)"
  done
  echo

  echo "-- units --"
  for u in huou07-ddns.timer kiri.service kiri-wg-easy.service ts-wg-endpoint.service cloudflared.service; do
    printf '  %-28s %s/%s\n' "$u" "$(systemctl is-enabled "$u" 2>&1)" "$(systemctl is-active "$u" 2>&1)"
  done
  echo "  Turtle Shell helper (user unit): $(systemctl --machine=huou07@.host --user is-active turtle-shell-helper.service 2>&1)"
  echo

  echo "-- wireguard --"
  ip -br addr show wg0 2>&1
  wg show wg0 2>&1 | grep -E "listening port|peer:|endpoint:|latest handshake:" || echo "  wg0 not up"
  echo "  inbound_udp_3478: $(nft list table ip6 filter 2>/dev/null | grep -o 'iifname "enp0s31f6" udp dport 3478 counter packets [0-9]* bytes [0-9]*' | head -1)"
  echo

  echo "-- ddns --"
  echo "  state: $(cat /var/lib/huou07-ddns/state.json 2>&1)"
  journalctl -u huou07-ddns.service -n 4 --no-pager 2>/dev/null | sed 's/^/  /'
  echo "  runs_since_boot: $(journalctl -u huou07-ddns.service --since "$(date -d "@$(( $(date +%s) - $(cut -d. -f1 /proc/uptime) ))" '+%F %T')" --no-pager 2>/dev/null | grep -c 'result=')"
  echo "  errors_since_boot: $(journalctl -u huou07-ddns.service --since "$(date -d "@$(( $(date +%s) - $(cut -d. -f1 /proc/uptime) ))" '+%F %T')" --no-pager 2>/dev/null | grep -c 'error:')"
  echo

  echo "-- services (loopback) --"
  for p in 8765 4000 3080 14096 20128 20129 20132; do
    printf '  %s=%s\n' "$p" "$(curl -s -m 4 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$p/" 2>/dev/null || echo ERR)"
  done
  echo "-- services (wg0 10.8.0.1) --"
  for p in 8765 4000 3080 14096 20128 20129 20132; do
    printf '  %s=%s\n' "$p" "$(curl -s -m 4 -o /dev/null -w '%{http_code}' "http://10.8.0.1:$p/" 2>/dev/null || echo ERR)"
  done
  echo

  echo "-- firewall --"
  ufw status 2>&1 | head -2
} > "$R" 2>&1
chmod 644 "$R"
cp "$R" "$OUT/boot-$STAMP.txt"
chmod 644 "$OUT/boot-$STAMP.txt"
# Readable from the Mac over SSH: the evidence is worthless if only root can
# see it after the reboot that produced it.
chmod 755 "$OUT"
