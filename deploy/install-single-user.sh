#!/usr/bin/env bash
# Convert the packaged multi-account Turtle Shell into a plain single-user install.
# Everything (dashboard, helper, DSH, OpenCode) runs as the login user; paths are
# standard XDG locations; worker accounts, ACLs, the root helper and the
# system-services are removed.
#
# Privilege: asks for the owner's sudo password once up front, then relies on
# sudo's credential cache. It never requires NOPASSWD.
set -euo pipefail

REPO=${REPO:-$HOME/Projects/TurtleShell}
BIN=${BIN:-$REPO/target/release/ts-server}
HOME_DIR=${HOME:?}
INSTALL=$HOME_DIR/.local/lib/turtle-shell
CONFIG=$HOME_DIR/.config/turtle-shell
STATE=$HOME_DIR/.local/share/turtle-shell
UNITS=$HOME_DIR/.config/systemd/user
STAMP=$(date +%Y%m%d-%H%M%S)
BACKUP=$STATE/backups/$STAMP
# A flag file, not a `pgrep` over the process list: matching a command line also
# matched anything that merely mentioned the script's name (the test harness, a
# shell holding the path as an argument), and made the auto-prune refuse.
INSTALLING=$STATE/.installing
trap 'rm -f "$INSTALLING"' EXIT
RELEASE=$INSTALL/releases/$STAMP
# Packaged (system) units: current names plus the pre-rename ts-* names that an
# existing host still carries, plus the even older per-owner user units.
OLD_UNITS="/usr/lib/systemd/system/turtle-shell-helper.service /usr/lib/systemd/system/dsh.service /usr/lib/systemd/system/opencode-web.service /usr/lib/systemd/system/turtle-shell.service /usr/lib/systemd/system/ts-helper.service /usr/lib/systemd/system/ts-dsh.service /usr/lib/systemd/system/ts-opencode.service"
# Only the pre-rename names are retired. `dsh.service` and `opencode-web.service`
# are the units this script writes, so they are rewritten in place and never
# stopped here: a running harness outlives an upgrade. The owner asked explicitly
# that installing must not take DeepSeek Harness down.
OLD_USER_UNITS="ts-helper.service ts-dsh.service ts-opencode.service"

log() { printf '\n== %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

[[ $(id -u) -ne 0 ]] || die "run as the owner account (huou07), not root"
[[ -x $BIN ]] || die "missing release binary: $BIN"
# Honour a NOPASSWD sudoers rule instead of prompting: `sudo -v` asks for a
# password even when the owner is already authorized, which fails without a tty.
sudo -n true 2>/dev/null || sudo -v || die "this cutover needs sudo; enter the owner's password to continue"
command -v systemctl >/dev/null || die "systemctl missing"

log "Backing up the packaged layout to $BACKUP"
mkdir -p "$BACKUP" "$STATE"
printf '%s\n' "$$" >"$INSTALLING"
sudo tar -C / -czf "$STATE/root-backup.tar.gz" \
  etc/turtle-shell var/lib/turtle-shell var/lib/ts-control \
  var/lib/ts-private opt/turtle-shell usr/lib/turtle-shell \
  2>/dev/null || true
sudo chown "$(id -u):$(id -g)" "$STATE/root-backup.tar.gz"
UNIT_PATHS=()
for u in $OLD_UNITS; do UNIT_PATHS+=("${u#/}"); done
sudo tar -C / -czf "$BACKUP/system-units.tar.gz" "${UNIT_PATHS[@]}" 2>/dev/null || true
sudo chown "$(id -u):$(id -g)" "$BACKUP/system-units.tar.gz"
getent passwd >"$BACKUP/passwd.txt"; getent group >"$BACKUP/group.txt"
sudo getfacl -p "$HOME_DIR" >"$BACKUP/acl.before" 2>/dev/null || true
sudo chown "$(id -u):$(id -g)" "$BACKUP/acl.before" 2>/dev/null || true

log "Installing release $STAMP"
mkdir -p "$RELEASE/bin" "$RELEASE/web/static" "$RELEASE/deploy" "$RELEASE/libexec"
install -m 755 "$BIN" "$RELEASE/bin/ts-server"
cp -a "$REPO/web/static/." "$RELEASE/web/static/"
# The launcher ships from the checkout. Copying whichever copy happens to be on
# the host already installed a stale variant once, so prefer the reviewed source
# and fall back to the host copies only for a checkout that does not carry it.
LAUNCHER=$REPO/deploy/dsh-dashboard-launcher.py
if [[ -f $LAUNCHER ]]; then
  install -m 755 "$LAUNCHER" "$RELEASE/libexec/dsh-dashboard-launcher.py"
elif sudo test -f /usr/local/libexec/ts/dsh-dashboard-launcher.py; then
  sudo cat /usr/local/libexec/ts/dsh-dashboard-launcher.py >"$RELEASE/libexec/dsh-dashboard-launcher.py"
elif [[ -f $HOME_DIR/.local/share/turtle-shell/dsh-dashboard-launcher.py ]]; then
  cp "$HOME_DIR/.local/share/turtle-shell/dsh-dashboard-launcher.py" "$RELEASE/libexec/dsh-dashboard-launcher.py"
else
  die "DSH dashboard launcher not found"
fi
chmod 755 "$RELEASE/libexec/dsh-dashboard-launcher.py"
ln -sfn "$RELEASE" "$INSTALL/current"

# The pre-rename layout keeps the owner's registry, session database and NAS
# under `huou07-playground`. Copy them once into the new directories before the
# units start, or an upgrade would look like a fresh install and orphan them.
# Copy (never move) so a rollback to the previous unit still has its data.
log "Adopting data from the pre-rename layout"
for pair in \
  "$HOME_DIR/.local/share/huou07-playground:$STATE" \
  "$HOME_DIR/.config/huou07-playground:$CONFIG"; do
  legacy=${pair%%:*}
  target=${pair##*:}
  [[ -d $legacy ]] || continue
  mkdir -p "$target"
  # `--keep-existing` semantics: a file already written for Turtle Shell wins,
  # so re-running the installer never overwrites newer data with an old copy.
  cp -an --preserve=mode "$legacy/." "$target/" 2>/dev/null || true
done

log "Writing single-user configuration"
mkdir -p "$CONFIG" "$STATE/nas" "$STATE/run" "$STATE/control" "$STATE/backups"
cat >"$CONFIG/dashboard.env" <<EOF
HOST=127.0.0.1
PORT=8765
STATIC_DIR=$INSTALL/current/web/static
APPS_FILE=$STATE/apps.json
TS_STATE_DIR=$STATE
TS_NAS_DIR=$STATE/nas
TS_CONTROL_DIR=$STATE/control
TS_PRIVATE_SERVICES=$CONFIG/private-services.json
TS_DSH_LAUNCHER=$INSTALL/current/libexec/dsh-dashboard-launcher.py
DSH_URL_FILE=$STATE/run/dsh-url
POWER_FILE=/var/lib/turtle-shell-power/sample.json
GPU_FILE=/var/lib/turtle-shell-gpu/sample.json
WG_STATUS_FILE=/var/lib/huou07-wg-easy-status/status.json
EOF
chmod 600 "$CONFIG/dashboard.env"
if sudo test -f /etc/turtle-shell/private-services.json; then
  sudo cat /etc/turtle-shell/private-services.json >"$CONFIG/private-services.json"
fi
chmod 600 "$CONFIG/private-services.json"
[[ -f $CONFIG/opencode-web.env ]] || touch "$CONFIG/opencode-web.env"
chmod 600 "$CONFIG/opencode-web.env"

log "Migrating registry, owner database and NAS"
if sudo test -f /var/lib/turtle-shell/apps.json; then
  sudo cat /var/lib/turtle-shell/apps.json >"$STATE/apps.json"
fi
if sudo test -f /var/lib/turtle-shell/owner.db; then
  sudo cat /var/lib/turtle-shell/owner.db >"$STATE/owner.db"
fi
if [[ -d /var/lib/ts-private/nas ]]; then
  sudo cp -a /var/lib/ts-private/nas/. "$STATE/nas/"
fi
sudo chown -R "$(id -u):$(id -g)" "$STATE" "$CONFIG"

mkdir -p "$UNITS"
# Retire the pre-rename units first: the new dsh.service and opencode-web.service
# reuse those exact filenames, so removing them afterwards would delete our own units.
log "Retiring pre-rename user units"
for unit in $OLD_USER_UNITS; do
  systemctl --user disable --now "$unit" >/dev/null 2>&1 || true
  rm -f "$UNITS/$unit"
done
# Rewrite dsh.service and opencode-web.service without touching a live process:
# dropping the stale file keeps a renamed ExecStart from loading, but the units
# are re-created below and only started when their port is free.
rm -f "$UNITS/dsh.service" "$UNITS/opencode-web.service"

log "Writing user units"
# turtle-shell-helper.service is WantedBy=default.target. Ordering it After=
# default.target closes a cycle and makes systemd delete the start jobs of the
# helper, the dashboard and OpenCode at every boot ("Found ordering
# cycle on turtle-shell.service/start"). Order after the network instead.
cat >"$UNITS/turtle-shell-helper.service" <<EOF
[Unit]
Description=Turtle Shell control helper (single user)
After=network-online.target

[Service]
Type=simple
EnvironmentFile=$CONFIG/dashboard.env
ExecStart=$INSTALL/current/bin/ts-server helper
Restart=on-failure
RestartSec=3
UMask=0077

[Install]
WantedBy=default.target
EOF
cat >"$UNITS/turtle-shell.service" <<EOF
[Unit]
Description=Turtle Shell dashboard (single user)
After=turtle-shell-helper.service
Wants=turtle-shell-helper.service

[Service]
Type=simple
EnvironmentFile=$CONFIG/dashboard.env
ExecStart=$INSTALL/current/bin/ts-server
Restart=on-failure
RestartSec=3
UMask=0077

[Install]
WantedBy=default.target
EOF
cat >"$UNITS/dsh.service" <<EOF
[Unit]
Description=DeepSeek Harness web (single user)
After=turtle-shell-helper.service

[Service]
Type=simple
EnvironmentFile=$CONFIG/dashboard.env
ExecStart=/usr/bin/python3 $INSTALL/current/libexec/dsh-dashboard-launcher.py
Restart=on-failure
RestartSec=3
UMask=0077

[Install]
WantedBy=default.target
EOF
cat >"$UNITS/opencode-web.service" <<EOF
[Unit]
Description=OpenCode web (single user)
After=turtle-shell-helper.service

[Service]
Type=simple
EnvironmentFile=$CONFIG/dashboard.env
EnvironmentFile=$CONFIG/opencode-web.env
ExecStart=$HOME_DIR/.local/bin/opencode web --hostname 127.0.0.1 --port 4097
Restart=on-failure
RestartSec=3
UMask=0077

[Install]
WantedBy=default.target
EOF

# Refuse to install a unit that is started by a target it also orders after:
# systemd reports "Found ordering cycle" at boot and silently drops the job.
for written in "$UNITS"/turtle-shell-helper.service "$UNITS"/turtle-shell.service \
    "$UNITS"/dsh.service "$UNITS"/opencode-web.service; do
  wanted=$(sed -n 's/^WantedBy=//p' "$written" | tr ' ' '\n' | sort -u)
  after=$(sed -n 's/^After=//p' "$written" | tr ' ' '\n' | sort -u)
  cycle=$(comm -12 <(printf '%s\n' "$wanted") <(printf '%s\n' "$after") | tr -d ' ')
  if [[ -n $cycle ]]; then
    # Nothing was enabled or started yet, so drop the bad units and stop here.
    rm -f "$UNITS"/turtle-shell-helper.service "$UNITS"/turtle-shell.service \
      "$UNITS"/dsh.service "$UNITS"/opencode-web.service
    die "$(basename "$written") both installs into and orders after '$cycle' (ordering cycle)"
  fi
done

rollback() {
  log "Rolling back to the packaged services"
  # Only the two units this run started are stopped. A harness that was already
  # serving before the cutover is left alone, because taking it down is the one
  # thing the owner ruled out.
  systemctl --user disable --now turtle-shell.service turtle-shell-helper.service >/dev/null 2>&1 || true
  sudo systemctl enable --now turtle-shell.service turtle-shell-helper.service >/dev/null 2>&1 || true
  exit 1
}

log "Stopping packaged services"
sudo systemctl disable --now dsh.service opencode-web.service turtle-shell.service turtle-shell-helper.service \
  ts-dsh.service ts-opencode.service ts-helper.service \
  turtle-shell-power.timer turtle-shell-gpu.timer turtle-shell-wg-status.timer || true
log "Reclaiming files left behind by retired legacy accounts under $HOME_DIR (container storage keeps its idmapped ownership)"
sudo find "$HOME_DIR" -xdev \
  \( -path "$HOME_DIR/.local/share/containers" -o -path "$HOME_DIR/.local/share/docker" \) -prune -o \
  -not -user "$(id -u)" -exec chown -h "$(id -u):$(id -g)" {} +

log "Removing legacy ACLs (this takes a minute)"
sudo setfacl -Rb "$HOME_DIR"

# A port that is already served belongs to a process this script did not start
# and must not replace. `dsh.service` is inactive on a host whose harness was
# launched by hand or by the dashboard launcher, and starting it would fail with
# EADDRINUSE and, worse, invite a restart loop against the live one.
port_busy() {
  (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null
}

log "Starting the single-user stack"
systemctl --user daemon-reload
systemctl --user enable turtle-shell-helper.service turtle-shell.service dsh.service opencode-web.service
systemctl --user start turtle-shell-helper.service
sleep 1
systemctl --user start turtle-shell.service
for pair in 3080:dsh.service 4097:opencode-web.service; do
  port=${pair%%:*}
  unit=${pair#*:}
  if port_busy "$port"; then
    # Do not stop it either: `systemctl stop` on a unit that happens to own the
    # live process is exactly the outage this branch exists to prevent.
    printf 'port %s is already served; leaving %s untouched (enabled only)\n' "$port" "$unit"
  else
    systemctl --user restart "$unit" >/dev/null 2>&1 || systemctl --user start "$unit" >/dev/null 2>&1 || true
  fi
done

log "Verifying health"
for i in $(seq 1 30); do
  health=$(curl -fsS -m 2 http://127.0.0.1:8765/api/health 2>/dev/null || true)
  [[ $health == *'"ok":true'* ]] && break
  sleep 1
done
[[ ${health:-} == *'"ok":true'* ]] || { echo "dashboard health failed: ${health:-none}" >&2; journalctl --user -u turtle-shell.service -n 40 --no-pager || true; rollback; }
printf 'dashboard: %s\n' "$health"
for port in 3080 4097; do
  ok=""
  for i in $(seq 1 45); do
    if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then ok=1; break; fi
    sleep 1
  done
  [[ -n $ok ]] || { echo "port $port did not come up" >&2; journalctl --user -n 40 --no-pager || true; rollback; }
  printf 'port %s: up\n' "$port"
done

log "Checking that every service runs as $(id -un)"
ps -o user=,pid=,cmd= -C ts-server | sed 's/^/  /'
ps -u "$(id -un)" -o pid=,cmd= | grep -E 'ts-server|dsh.web|opencode' | sed 's/^/  /' || true

log "Removing retired legacy accounts and groups"
for user in turtle-shell ts-lab dsh-worker codex-worker opencode-worker lab-owner; do
  sudo userdel "$user" 2>/dev/null || true
done
for group in turtle-shell ts-dsh-link huou07-dsh-link dsh-worker codex-worker opencode-worker; do
  sudo groupdel "$group" 2>/dev/null || true
done

log "Removing packaged paths"
sudo rm -rf /etc/turtle-shell /etc/systemd/system/ts-dsh.service.d \
  /etc/systemd/system/dsh.service.d /etc/systemd/system/opencode-web.service.d \
  /var/lib/turtle-shell /var/lib/ts-control /var/lib/ts-private \
  /var/lib/ts-lab-home /var/lib/lab-owner-home /var/lib/turtle-shell-power \
  /var/lib/turtle-shell-gpu /var/lib/huou07-wg-easy-status \
  /opt/turtle-shell /run/ts /run/huou07-dsh-link \
  /usr/lib/turtle-shell /usr/local/libexec/ts /usr/local/libexec/ts-net
sudo rm -f $OLD_UNITS
sudo systemctl daemon-reload
systemctl --user daemon-reload
systemctl --user start turtle-shell-helper.service turtle-shell.service >/dev/null 2>&1 || true

log "Installing hardware samplers (CPU power, Intel GPU, WireGuard status)"
sudo install -d -o root -g root -m 0755 /usr/local/libexec/ts
sudo install -o root -g root -m 0755 "$REPO/deploy/power.py" /usr/local/libexec/ts/power.py
sudo install -o root -g root -m 0755 "$REPO/deploy/gpu.py" /usr/local/libexec/ts/gpu.py
for sampler in power gpu; do
  sed "s|/opt/turtle-shell/current/deploy/|/usr/local/libexec/ts/|" \
    "$REPO/deploy/systemd/turtle-shell-$sampler.service" \
    | sudo tee /etc/systemd/system/turtle-shell-$sampler.service >/dev/null
  sudo install -m 0644 "$REPO/deploy/systemd/turtle-shell-$sampler.timer" \
    /etc/systemd/system/turtle-shell-$sampler.timer
done
sudo install -m 0644 "$REPO/deploy/systemd/turtle-shell-wg-status.service" /etc/systemd/system/turtle-shell-wg-status.service
sudo install -m 0644 "$REPO/deploy/systemd/turtle-shell-wg-status.timer" /etc/systemd/system/turtle-shell-wg-status.timer
sudo systemctl daemon-reload
sudo systemctl enable --now turtle-shell-power.timer turtle-shell-gpu.timer turtle-shell-wg-status.timer >/dev/null

# Every run leaves a complete release tree behind and only `current` is ever
# executed, so without this the install root grows by 13 MB per upgrade (99
# trees, 1.1 GB, by 2026-12-08). The prune keeps `current` and the newest few,
# which is exactly what a rollback needs.
log "Pruning old release trees"
TURTLE_SHELL_INSTALL=$INSTALL "$REPO/tools/prune-host-state.sh" \
  --keep-tmp --from-installer >/dev/null || true

log "Done"
echo "State:   $STATE"
echo "Config:  $CONFIG"
echo "Install: $INSTALL/current"
echo "Backup:  $STATE/root-backup.tar.gz and $BACKUP/"
