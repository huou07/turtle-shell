#!/usr/bin/env bash
# Reclaim the disk each install and each release build leaves behind.
#
# Two things grow without bound on this host: every `deploy/install-single-user.sh`
# run writes a complete 13 MB release tree under ~/.local/lib/turtle-shell/releases
# (99 of them by 2026-12-08, 1.1 GB) while only the one `current` points at is
# ever executed, and every release build leaves the extracted packages, the
# per-run audit output and a fetched advisory database in /tmp and artifacts/.
#
# This script keeps the releases the owner could still roll back to and deletes
# the rest, then clears the build residue. It touches nothing a running service
# reads: `current` is resolved before anything is removed, and a release is kept
# if it is the resolved target or one of the newest $KEEP.
#
# Usage: tools/prune-host-state.sh [--dry-run] [--keep N] [--keep-tmp] [--deep]
set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
INSTALL=${TURTLE_SHELL_INSTALL:-$HOME/.local/lib/turtle-shell}
RELEASES=$INSTALL/releases
KEEP=3
DRY=0
KEEP_TMP=0
DEEP=0
FROM_INSTALLER=0

log() { printf '\n== %s\n' "$*"; }
say() { printf '   %s\n' "$*"; }

while [[ $# -gt 0 ]]; do
  case $1 in
    --dry-run) DRY=1 ;;
    --keep) KEEP=${2:?--keep needs a count}; shift ;;
    --keep-tmp) KEEP_TMP=1 ;;
    --deep) DEEP=1 ;;
    --from-installer) FROM_INSTALLER=1 ;;
    *) printf 'usage: %s [--dry-run] [--keep N] [--keep-tmp] [--deep] [--from-installer]\n' "$0" >&2; exit 2 ;;
  esac
  shift
done

[[ $KEEP =~ ^[0-9]+$ ]] || { printf 'error: --keep expects a number\n' >&2; exit 2; }

remove() {
  if [[ $DRY = 1 ]]; then
    say "would remove $1"
    return
  fi
  # /var/tmp itself is writable, so a writable parent says nothing about the
  # tree under it: a native-check staging directory is created by a sudo run and
  # every file in it is root-owned. Try the cheap path, then fall back.
  if rm -rf -- "$1" 2>/dev/null; then
    :
  elif sudo -n true 2>/dev/null; then
    sudo rm -rf -- "$1"
  else
    say "skipped $1 (needs sudo and it is not cached)"
    # A skip is not a failure: the run continues and reports it. Returning 1
    # here would abort the whole prune under `set -e`.
    return 0
  fi
  say "removed $1"
}

size_of() { du -sh -- "$1" 2>/dev/null | cut -f1 || echo '?'; }

# Nothing is pruned while another install is mid-run: a release directory
# appears before `current` is repointed, so a concurrent run's tree would look
# unused. The installer marks itself with a pid file and calls back with
# --from-installer once `current` is repointed.
#
# A `pgrep` over command lines was the first attempt and it was wrong twice: it
# matched the installer's own process (so the auto-prune never ran) and any
# shell that merely named the script. A pid file says exactly what is running,
# and a stale one is ignored once its process is gone.
INSTALLING_FILE=$INSTALL/.installing
if [[ $FROM_INSTALLER = 0 && -f $INSTALLING_FILE ]]; then
  installer_pid=$(tr -dc '0-9' <"$INSTALLING_FILE" || true)
  if [[ -n $installer_pid ]] && kill -0 "$installer_pid" 2>/dev/null; then
    printf 'error: an install is running (pid %s); prune after it finishes\n' "$installer_pid" >&2
    exit 1
  fi
fi

if [[ -d $RELEASES ]]; then
  log "Releases under $RELEASES"
  current=$(readlink -f "$INSTALL/current" 2>/dev/null || true)
  # Newest first, by the timestamp directory name, so the retained set is
  # deterministic instead of depending on mtimes an edit could reorder.
  mapfile -t all < <(find "$RELEASES" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' | sort -r)
  kept=0
  total_before=0
  for name in "${all[@]}"; do
    total_before=$((total_before + $(du -sk "$RELEASES/$name" | cut -f1)))
    path=$(readlink -f "$RELEASES/$name")
    if [[ -n $current && $path == "$current" ]]; then
      say "keep $name (current)"
      continue
    fi
    if (( kept < KEEP )); then
      say "keep $name (recent)"
      kept=$((kept + 1))
      continue
    fi
    remove "$RELEASES/$name"
  done
  if (( ${#all[@]} > 0 )); then
    say "$(size_of "$RELEASES") before"
  fi
else
  log "No releases directory at $RELEASES"
fi

# The build residue under /tmp belongs to release runs that already finished and
# to the extracted packages used for a local install. Each is regenerated on
# demand, so none of it is evidence the repository keeps.
log "Build residue"
for path in \
  "$ROOT/dist/install" \
  "$ROOT/dist/local-first" \
  "$ROOT/dist/local-repeat" \
  "$ROOT/dist/release" \
  "$ROOT/artifacts/release-audit"; do
  [[ -e $path ]] || continue
  remove "$path"
done

# The advisory database is a git clone that tools/release-local.sh re-fetches (it
# records the remote HEAD and fails if the clone is stale), so the working tree
# and the objects under .git are both disposable between releases.
if [[ -e $ROOT/artifacts/rustsec-advisory-db ]]; then
  remove "$ROOT/artifacts/rustsec-advisory-db"
fi

# The incremental half of the Rust target directory is rebuilt from scratch by
# the next edit anyway; keeping it between the long gaps in this project only
# spends disk (112 MB of a 857 MB target here). Dependencies stay cached, since
# dropping those turns the next `make check` into a full from-scratch build.
if [[ -d $ROOT/target/debug/incremental ]]; then
  remove "$ROOT/target/debug/incremental"
fi
if [[ $DEEP = 1 && -d $ROOT/target ]]; then
  # --deep drops the dependency cache too: the largest single saving, at the
  # cost of a full rebuild next time.
  remove "$ROOT/target"
fi

if [[ $KEEP_TMP = 0 ]]; then
  # Release runs extract packages into /tmp and stage the binary for a native
  # check under /var/tmp; both are 100+ MB per run and neither is referenced
  # afterwards. Chromium keeps a profile per browser-lane run, and every
  # browser lane in this project opens one.
  for path in /tmp/rel2[0-9] /tmp/ts-rel[0-9] /tmp/debcheck* /tmp/exetest* /tmp/btest \
              /tmp/relstamp /tmp/j23 /tmp/ts-pycache-uid* /tmp/cr-cdp* \
              /var/tmp/ts-native-stage-* /var/tmp/ts-final-* /var/tmp/ts-probe-*; do
    # shellcheck disable=SC2086 # deliberate glob expansion
    [[ -e $path ]] || continue
    remove $path
  done
else
  say 'keeping /tmp residue (--keep-tmp)'
fi

log "Done"
df -h --output=avail / | tail -1 | awk '{printf "   %s available on /\n", $1}'
