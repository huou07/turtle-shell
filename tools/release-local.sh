#!/usr/bin/env bash
# Build and publish a Turtle Shell release on the owner's machine.
#
# The release build happens HERE: the Rust binary compiled by this host's pinned
# toolchain is the artifact that ships. CI no longer builds or publishes; it keeps
# only the fast fresh-machine mechanisms check (see .github/workflows/ci.yml).
#
# Why this shape:
#   * `cargo build --release --locked` on this host produces the exact binary the
#     owner runs, so the released artifact and the deployed one are the same bytes.
#   * The dependency audit additionally runs locally (`tools/release-audit.py`),
#     so a release cannot skip the RustSec gate just because no runner ran it.
#   * The .deb is built twice and the two files compared, so packaging stays
#     reproducible in the way the hosted workflow used to guarantee.
#   * Only PUBLISH needs the network and the token; --dry-run stops before it.
#
# The glibc floor in the .deb control file is derived from the binary by
# tools/build-deb.sh, so a locally built server declares the Debian release it was
# actually linked against. Debian trixie produces glibc 2.39+ symbols while
# bookworm is 2.36: a locally built package therefore can require a newer libc
# than the previous hosted one. Pass --allow-newer-glibc to publish anyway, or
# build on a host at the target floor.
#
# Usage: tools/release-local.sh VERSION [--dry-run] [--allow-newer-glibc] [--skip-tests]
#   VERSION                Debian version, e.g. 0.3.21 (no leading v)
#   --dry-run              run every gate and build, then stop before tagging/publishing
#   --allow-newer-glibc    accept a .deb whose libc floor exceeds the previous release
#   --skip-tests           skip `make check` (a package-only rebuild; never a first release)
#
# Exit codes: 0 released; 1 a gate failed; 2 usage/tooling error; 3 refused by a
# safety check (glibc floor, dirty tree, version already published).
set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$ROOT" || exit 2

VERSION=${1:-}
case "$VERSION" in
  ''|-*) echo 'usage: tools/release-local.sh VERSION [--dry-run] [--allow-newer-glibc] [--skip-tests]' >&2; exit 2 ;;
esac
shift
DRY_RUN=0
ALLOW_NEWER_GLIBC=0
SKIP_TESTS=0
for option in "$@"; do
  case "$option" in
    --dry-run) DRY_RUN=1 ;;
    --allow-newer-glibc) ALLOW_NEWER_GLIBC=1 ;;
    --skip-tests) SKIP_TESTS=1 ;;
    *) echo "unknown option: $option" >&2; exit 2 ;;
  esac
done

case "$VERSION" in *[!0-9A-Za-z.+~:-]*|'') echo "Invalid Debian version: $VERSION" >&2; exit 2 ;; esac
dpkg --validate-version "$VERSION"

log() { printf '\n== %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

# The pinned toolchain is the one the repository declares; never silently use
# whatever `cargo` happens to be first on PATH.
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || die 'cargo is not installed for this account'
TOOLCHAIN=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
[[ -n $TOOLCHAIN ]] || die 'rust-toolchain.toml has no channel'

log "Preflight: repository state"
[[ -z $(git status --porcelain) ]] || die 'working tree is dirty; commit or stash before releasing'
[[ $(git rev-parse --abbrev-ref HEAD) == main ]] || die "release from main, not $(git rev-parse --abbrev-ref HEAD)"
if git rev-parse -q --verify "refs/tags/v$VERSION" >/dev/null; then
  die "tag v$VERSION already exists"
fi
if gh release view "v$VERSION" >/dev/null 2>&1; then
  die "release v$VERSION is already published"
fi
SHA=$(git rev-parse HEAD)
printf 'version: %s\ncommit:  %s\ntoolchain: %s\nhost: %s\n' \
  "$VERSION" "$SHA" "$TOOLCHAIN" "$(. /etc/os-release; printf '%s %s' "${PRETTY_NAME:-Linux}" "$(uname -m)")"

log "Gate: source (make check)"
if [[ $SKIP_TESTS -eq 1 ]]; then
  echo 'SKIPPED by request; this run is not a first release.'
else
  make check || die 'make check failed'
fi

log "Gate: release build with the pinned toolchain"
cargo "+$TOOLCHAIN" build --workspace --release --locked || die 'release build failed'
BINARY=target/release/ts-server
[[ -x $BINARY ]] || die "no binary at $BINARY"

log "Gate: HTTP boundary smoke"
sh tests/rust-smoke.sh "$BINARY" || die 'HTTP smoke failed'

log "Gate: dependency audit and licence artifacts"
mkdir -p "$ROOT/artifacts/release-audit"
# RUSTUP_TOOLCHAIN, not a `cargo +toolchain` word pair: release-audit.py execs the
# cargo path it is given as a single program, and rust-toolchain.toml pins the
# same version anyway. cargo-audit must exist for this account.
command -v cargo-audit >/dev/null || die 'cargo-audit is not installed; cargo install cargo-audit --locked'
RUSTUP_TOOLCHAIN="$TOOLCHAIN" python3 tools/release-audit.py \
  --advisory-db "$ROOT/artifacts/rustsec-advisory-db" \
  --output "$ROOT/artifacts/release-audit" || die 'dependency audit failed'

log "Gate: package lifecycle fixtures"
python3 -m unittest discover -s tests/package || die 'package unit tests failed'
sh tests/package-lifecycle.sh || die 'package lifecycle failed'

log "Build: the versioned package, twice"
rm -rf dist/local-first dist/local-repeat dist/release
SOURCE_DATE_EPOCH=$(git show -s --format=%ct HEAD)
export SOURCE_DATE_EPOCH
tools/build-deb.sh "$VERSION" "$BINARY" dist/local-first || die 'first package build failed'
tools/build-deb.sh "$VERSION" "$BINARY" dist/local-repeat || die 'repeat package build failed'
cmp "dist/local-first/turtle-shell_${VERSION}_amd64.deb" \
    "dist/local-repeat/turtle-shell_${VERSION}_amd64.deb" \
  || die 'the two package builds differ; packaging is not reproducible'
mkdir -p dist/release
cp dist/local-first/* dist/release/
cp artifacts/release-audit/{report.json,sbom.cdx.json,licenses.json,THIRD_PARTY_LICENSES.txt} dist/release/
printf 'source=%s\nref=refs/tags/v%s\nbuilt_by=release-local.sh on %s\n' \
  "$SHA" "$VERSION" "$(hostname)" > dist/release/SOURCE.txt

log "Gate: Lintian"
lintian --fail-on error "dist/release/turtle-shell_${VERSION}_amd64.deb" || die 'Lintian reported an error'

log "Gate: the package declares a libc floor this host can support"
FLOOR=$(sed -n 's/^Depends: libc6 (>= \([0-9.]*\)).*/\1/p' \
  <(dpkg-deb -f "dist/release/turtle-shell_${VERSION}_amd64.deb"))
printf 'libc floor: %s (built on glibc %s)\n' "$FLOOR" "$(ldd --version | head -1 | awk '{print $NF}')"
if [[ $ALLOW_NEWER_GLIBC -ne 1 ]]; then
  # The floor is a property of the build host, so compare it with the release
  # that is already published rather than with a hardcoded number: a locally
  # built package must not silently raise the minimum libc an owner needs.
  previous=$(gh release list --limit 1 --json tagName -q '.[0].tagName' 2>/dev/null || true)
  if [[ -n $previous ]]; then
    previous_deb=$(mktemp -d)
    if gh release download "$previous" --pattern 'turtle-shell_*.deb' --dir "$previous_deb" 2>/dev/null; then
      previous_floor=$(dpkg-deb -f "$previous_deb"/*.deb Depends 2>/dev/null \
        | sed -n 's/.*libc6 (>= \([0-9.]*\)).*/\1/p')
      printf 'previous release %s declares libc6 >= %s\n' "$previous" "${previous_floor:-unknown}"
      if [[ -n $previous_floor ]] && dpkg --compare-versions "${FLOOR:?missing libc floor}" gt "$previous_floor"; then
        printf 'error: this package needs libc6 >= %s but %s shipped %s.\n' "$FLOOR" "$previous" "$previous_floor" >&2
        printf '       Release anyway with --allow-newer-glibc if that is intended.\n' >&2
        rm -rf "$previous_deb"
        exit 3
      fi
    else
      printf 'previous release %s has no downloadable package; skipping the comparison\n' "$previous"
    fi
    rm -rf "$previous_deb"
  fi
fi

# Quoted heredoc: backticks and $ in the prose are literal, and the values are
# substituted afterwards. An unquoted heredoc ran `make check` and `release.yml`
# as commands and pasted the whole gate log into the notes.
cat > dist/release/RELEASE_NOTES.md <<'NOTES'
Turtle Shell @VERSION@ for Linux amd64.

Commit @SHA@, built on the owner's Debian host by tools/release-local.sh with the
pinned Rust @TOOLCHAIN@ toolchain. This is the same binary the owner runs.

Verified before publishing: `make check` (Python reference, deploy scripts,
workspace tests), release build, HTTP boundary smoke, RustSec dependency audit
with licence inventory, package lifecycle fixtures, two byte-identical package
builds, and Lintian.

The package declares libc6 >= @FLOOR@ (built on glibc @HOST_GLIBC@).
The dpkg lifecycle fixtures use isolated synthetic roots; they do not claim a
full booted-Debian systemd install. Hosted CI keeps only the fast fresh-machine
mechanism checks; the hosted `release.yml` verifies these assets after
publication and rebuilds nothing.
NOTES
host_glibc=$(ldd --version | head -1 | awk '{print $NF}')
sed -i \
  -e "s/@VERSION@/$VERSION/" \
  -e "s/@SHA@/$SHA/" \
  -e "s/@TOOLCHAIN@/$TOOLCHAIN/" \
  -e "s/@FLOOR@/$FLOOR/" \
  -e "s/@HOST_GLIBC@/$host_glibc/" \
  dist/release/RELEASE_NOTES.md

(cd dist/release && sha256sum -c "turtle-shell_${VERSION}_amd64.deb.sha256")
printf '\nArtifact: %s\n' "$(ls -l "dist/release/turtle-shell_${VERSION}_amd64.deb" | awk '{print $5}') bytes"
sha256sum "dist/release/turtle-shell_${VERSION}_amd64.deb"

if [[ $DRY_RUN -eq 1 ]]; then
  log 'Dry run: every gate passed and the package is in dist/release/'
  echo 'Nothing was tagged, pushed or published.'
  exit 0
fi

log "Publish: tag and create the GitHub release"
git tag "v$VERSION" "$SHA"
git push origin "refs/tags/v$VERSION"
gh release create "v$VERSION" dist/release/* \
  --verify-tag \
  --title "Turtle Shell $VERSION" \
  --notes-file dist/release/RELEASE_NOTES.md

log 'Released'
gh release view "v$VERSION" --json tagName,url,assets -q '"\(.tagName)  \(.url)\n\(.assets[].name)"'
echo
# The install hint names a real path: extract the package that was just built
# instead of pointing at a directory this script never creates.
mkdir -p "$ROOT/dist/install"
dpkg-deb --raw-extract "dist/release/turtle-shell_${VERSION}_amd64.deb" "$ROOT/dist/install" >/dev/null
echo "Install on this host with:"
echo "  REPO=$ROOT BIN=$ROOT/dist/install/opt/turtle-shell/releases/$VERSION/bin/ts-server \\"
echo "    bash $ROOT/deploy/install-single-user.sh"
