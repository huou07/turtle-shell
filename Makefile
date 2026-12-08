.PHONY: run check lint-python test-python test-package lint-rust test-rust build-release acceptance release prune

# The Rust lanes need a writable target directory and a usable cargo cache, and
# the Python lanes need somewhere to write bytecode caches. The Hub verify gate may
# run as a worker that owns neither this checkout nor the ambient caches, so resolve
# all three with a real writability probe (tools/cargo-env.sh) and honour explicit
# CARGO_TARGET_DIR/CARGO_HOME/PYTHONPYCACHEPREFIX values when they are usable.
CARGO_HOME := $(shell sh tools/cargo-env.sh cargo-home)
CARGO_TARGET_DIR := $(shell sh tools/cargo-env.sh target-dir)
PYTHONPYCACHEPREFIX := $(shell sh tools/cargo-env.sh pycache-prefix)
export CARGO_HOME
export CARGO_TARGET_DIR
export PYTHONPYCACHEPREFIX

run:
	python3 web/app.py

# The full local gate. This is the owner's machine gate: it compiles Rust and
# runs the release-critical suites. Hosted CI deliberately does NOT run this
# target; see the python-*, test-package and browser lanes it calls instead.
check: lint-python test-python test-package lint-rust test-rust
	python3 tools/check-framework.py

# --- Lanes that need no Rust toolchain -------------------------------------
# These are the lanes a fresh machine can prove: the Python reference server,
# the deploy scripts, the launcher and the isolated dpkg lifecycle fixtures.
lint-python:
	python3 -m py_compile deploy/security/*.py
	sh -n tools/turtle-shell-ssh-tunnel deploy/install.sh deploy/install-cockpit.sh deploy/install-cockpit-files.sh deploy/cockpit/turtle-shell-move-files/move deploy/uninstall.sh deploy/configure-wg-private-web-access.sh deploy/remove-wg-private-web-access.sh deploy/configure-wg-udp-access.sh deploy/remove-wg-udp-access.sh deploy/install-opencode-launcher.sh deploy/install-user-apps.sh deploy/install-wg-easy.sh deploy/wg-easy-wait-ready.sh deploy/install-codex-policy.sh deploy/check-codex-policy.sh deploy/network/install-ddns.sh deploy/network/ts-vpn-status deploy/boot-check/install.sh deploy/boot-check/verify.sh deploy/router-console/install.sh deploy/router-console/ts-router deploy/mac/tswg0
	bash -n deploy/install-single-user.sh tools/release-local.sh
	python3 -m py_compile web/app.py web/private_services.py deploy/private_firewall.py deploy/dsh-dashboard-launcher.py deploy/check-user-app-health.py deploy/check-user-app-runtime.py deploy/power.py deploy/gpu.py deploy/wg_status.py deploy/network/cloudflare_ddns.py deploy/network/wg_endpoint.py tests/test_cloudflare_ddns.py tests/test_wg_endpoint.py deploy/cockpit/turtle-shell-move-files/list tests/test_app.py tests/test_clean_install.py tests/test_power.py tests/test_gpu.py tests/test_wg_status.py tests/test_file_list.py tests/test_file_move.py tests/test_ssh_tunnel.py tests/test_private_services.py tests/test_private_firewall.py tools/verify-release.py tests/test_release_tools.py
	python3 -m py_compile tests/package/test_lifecycle.py tests/package/test_setup.py

test-python:
	python3 -m unittest discover -s tests -v

# The dpkg lifecycle fixtures build a fixture package from /bin/true, so they run
# on any Linux machine with dpkg and never need this workspace to be compiled.
test-package:
	python3 -m unittest discover -s tests/package -v
	sh tests/package-lifecycle.sh

# --- Lanes that need the pinned Rust toolchain -----------------------------
lint-rust:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets --locked -- -D warnings

test-rust:
	cargo test --workspace --locked

build-release:
	cargo build --workspace --release --locked

acceptance:
	npm run test:e2e

# One command for a release: gates, two identical package builds, audit and the
# optional publish. See tools/release-local.sh for the exact contract.
release:
	@test -n "$(VERSION)" || { echo 'usage: make release VERSION=0.3.21 [DRY=1]' >&2; exit 2; }
	tools/release-local.sh $(VERSION) $(if $(filter 1,$(DRY)),--dry-run,)

# Reclaim what installs and release builds leave behind: all but the newest few
# release trees under the install root, the extracted packages, the per-run audit
# output and the fetched advisory database. Nothing a running service reads is
# removed — `current` is resolved first and always kept.
#
# DEEP=1 also drops the Rust dependency cache (745 MB here), at the cost of a
# full rebuild the next time. DRY=1 lists without deleting.
prune:
	tools/prune-host-state.sh$(if $(DRY), --dry-run,)$(if $(DEEP), --deep,)
