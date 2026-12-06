#!/usr/bin/env bash
# Install the wg-easy endpoint rewriter and its oneshot unit.
#
# wg-easy bakes the endpoint into every client config it generates, and it keeps
# that value in its own SQLite state. On this host that value was a literal WAN
# address, so a regenerated config dialled an address that had already moved.
# This unit rewrites the stored value to the DDNS hostname once per boot.
#
# Ordering matters: the unit that creates wg0 differs per host, and the drop-in
# orders the rewrite after it so a boot-time run never races the container.
#
# The record and the endpoint name come from /etc/turtle-shell/ddns.env, which
# this script only creates when it is missing; an existing file is never
# rewritten, because it holds this deployment's private record.
#
# Usage: sudo deploy/network/install-wg-endpoint.sh [vpn.example.com]
set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
RECORD=${1:-}
LIB=/usr/local/libexec/ts-net
ENVF=/etc/turtle-shell/ddns.env
UNIT=ts-wg-endpoint.service
LEGACY=huou07-wg-endpoint.service

[[ $(id -u) -eq 0 ]] || { echo "run as root (sudo $0)" >&2; exit 1; }

echo "== installing $LIB/wg_endpoint.py"
install -d -o root -g root -m 0755 "$LIB"
install -o root -g root -m 0755 "$REPO/deploy/network/wg_endpoint.py" "$LIB/wg_endpoint.py"

install -d -o root -g root -m 0700 /etc/turtle-shell
if [[ ! -f $ENVF ]]; then
  [[ -n $RECORD ]] || { echo "usage: sudo $0 <record name> (no $ENVF yet)" >&2; exit 1; }
  printf 'DDNS_RECORD=%s\nWG_ENDPOINT_HOST=%s\nDDNS_IPV6_ONLY=1\n' "$RECORD" "$RECORD" >"$ENVF"
  chmod 600 "$ENVF"
  echo "== wrote $ENVF"
elif ! grep -q '^WG_ENDPOINT_HOST=' "$ENVF"; then
  # An existing file keeps its record; only a missing endpoint line is added,
  # from the record it already names.
  existing=$(sed -n 's/^DDNS_RECORD=//p' "$ENVF" | head -1)
  [[ -n $existing ]] || { echo "$ENVF has no DDNS_RECORD; add one before installing" >&2; exit 1; }
  echo "WG_ENDPOINT_HOST=$existing" >>"$ENVF"
  echo "== added WG_ENDPOINT_HOST to $ENVF"
else
  echo "== keeping existing $ENVF"
fi

echo "== writing unit and drop-in"
install -o root -g root -m 0644 \
  "$REPO/deploy/systemd/$UNIT" \
  "/etc/systemd/system/$UNIT"
install -d -o root -g root -m 0755 "/etc/systemd/system/$UNIT.d"
install -o root -g root -m 0644 \
  "$REPO/deploy/systemd/$UNIT.d/10-after-kiri-wg-easy.conf" \
  "/etc/systemd/system/$UNIT.d/10-after-kiri-wg-easy.conf"

# The old name is retired in the same step so two units cannot both rewrite the
# endpoint with different environments.
if [[ -f /etc/systemd/system/$LEGACY ]]; then
  echo "== retiring the legacy $LEGACY"
  systemctl disable --now "$LEGACY" 2>/dev/null || true
  rm -f "/etc/systemd/system/$LEGACY"
  rm -rf "/etc/systemd/system/$LEGACY.d"
fi

systemctl daemon-reload
systemctl enable "$UNIT"

echo "== report (read-only)"
/usr/bin/python3 "$LIB/wg_endpoint.py" || true
echo "== done. Apply once with: sudo systemctl start $UNIT"
