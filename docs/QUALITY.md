# Turtle Shell quality bar

Authority: this is Turtle Shell's definition of "good" for the product. It does not
replace [AGENTS.md](../AGENTS.md), [WORKING.md](WORKING.md), [SECURITY.md](SECURITY.md)
or the project's gates; where they disagree, the source, the exact-SHA CI runs and
observed host behaviour decide. For the live Debian lane, the owner authorization
in [PRODUCT.md](PRODUCT.md), [WORKING.md](WORKING.md) and [VALIDATION.md](VALIDATION.md)
supersedes the historical no-live-host defaults in `README.md`, `TOOLS.md` and the
project skills; those defaults hold again when that authorization ends.

Last reviewed: 2026-10-18.

## Supported targets

| Target | Claimed support | Evidence class | Last exact-source run |
|---|---|---|---|
| Debian Linux, owner host (live dashboard) | installed and healthy at version 0.3.x | MEASURED (live health) | systemd units + version check |
| Debian package (`.deb`) | built on the owner's Debian host by `tools/release-local.sh` | VERIFIED_NATIVE only for the artifact that host produced | owner host + hosted `release.yml` (verify only) |
| Browser matrix (Python and Rust lanes) | dashboard journeys on a disposable runner; the Rust lane runs the published binary | VERIFIED_BEHAVIORAL | hosted `ci.yml` |
| Disposable guest lab | packaging and adversarial-API acceptance | hosted CI runners | removed 2026-12-01; hosted jobs are the only disposable environment |
| Windows / macOS | not claimed | — | — |

Not claimed: any isolation between the owner and a harness (single-user mode has
none by design — see [SECURITY.md](SECURITY.md)), a published package repository,
or cross-platform support.

## Attributes

| Attribute | Target | How it is measured | Gate that enforces it | Current status |
|---|---|---|---|---|
| Correctness | admission gate passes | `bash tools/acceptance.sh` | acceptance | see recorded result |
| Correctness (source) | Python reference, deploy scripts and tests | `make check`; CI runs its toolchain-free subset (`make lint-python test-python test-package`) | verify | see recorded result |
| Security | PAM owner authentication, CSRF/Origin gate, peer-checked helper IPC, RustSec audit fails closed | `tools/release-audit.py` | CI jobs `secret-scan` and `package-lifecycle` | repository secret scan is gated; host-level review stays owner evidence, and there is no runtime scanner by design |
| Performance | resource cost of the Rust server and the guest baseline | `tools/check-performance-budget.py` over `tools/measure-product.py` | acceptance (`tools/acceptance.sh` performance lane) | bounded budget enforced on the named machine class; see Performance budget |
| Reliability | service health, restart, rollback of a package install | lifecycle scripts + systemd | lab/manual | partial |
| Accessibility / UX | roles, focus paths and screenshots in the browser matrix | `tests/e2e/ux.spec.mjs` | CI browser lane | verified for covered journeys; no pixel assertions |
| Compatibility | Debian package on the supported release; the libc floor follows the build host | `tools/release-local.sh` refuses a floor above 2.36 unless told otherwise, and `release.yml` verifies the published floor | host lane + `release.yml` | host authority for the artifact, hosted for its published set |
| Maintainability | docs index complete, links resolve, framework checks | `tools/check-framework.py` | CI + `make check` | index is now complete and gated: every `docs/**/*.md` needs a `Current`/`Historical` entry |
| Cost | package size and build time | builder output | manual | partially measured |

## Known gaps, in priority order

1. The crate version (`0.1.0` in `crates/server/Cargo.toml`) has no link to the
   package version (`0.3.x`): `tools/build-deb.sh` stamps whatever version it is
   given, so the crate and the `.deb` can drift. A build-time assertion would
   close it.
2. The browser lane's Rust dashboard journeys are still unverified (see
   [VALIDATION.md](VALIDATION.md)); the Python lane is the one that runs.
3. `tools/security-audit.py` and the CI `security-audit` job were removed on
   2026-12-01 with the detection and policy surfaces they audited. Host-level
   inspection is now owner evidence only; the repository `secret-scan` job remains.
4. The performance budget is enforced by `tools/acceptance.sh` on the named
   Debian OptiPlex-class host only. Hosted CI is a different machine class and
   does not enforce it.
5. No tracing/log crate; only `eprintln`, so a deployed failure is hard to
   diagnose from evidence.
6. The `clippy::pedantic` group is not enabled, but the warranty lints that
   paid for themselves are. Measured on 2026-12-04 (rustc/clippy 1.90.0,
   `cargo clippy --workspace --all-targets --locked`): the full `pedantic` group
   is 603 warnings across 34 lints (`as_conversions` 134 and
   `map_unwrap_or` 46 are style, not correctness). What the workspace gates
   instead, in `Cargo.toml` under `[workspace.lints]`, is the subset that finds
   real faults: `unsafe_op_in_unsafe_fn`, `unwrap_used`,
   `undocumented_unsafe_blocks`, `missing_assert_message`, `panic_in_result_fn`,
   `dbg_macro` and `todo`. Enabling them took the tree from 452 warnings to 0 by
   fixing the call sites — every `unsafe` block now carries a `SAFETY:` comment
   and every answer path returns an error instead of panicking. `clippy.toml`
   allows `unwrap`/`expect`/`print` inside `#[cfg(test)]`, where panicking is the
   assertion mechanism.
   Deliberately not enabled: `multiple_unsafe_ops_per_block` (the remaining
   blocks are one operation built from several syscalls — a `pre_exec` sequence,
   a PAM conversation — and splitting them would hide the invariant the single
   `SAFETY:` comment asserts), `as_conversions` and `pedantic` as a group.

## Performance budget

Machine class: Debian 13 (trixie) x86_64, Dell OptiPlex Micro 7010, Intel Core
i5-13500T (20 threads), 15 GiB RAM — the owner's host, named because the budget
is calibrated on it. `tools/performance-budget.json` records the calibration and
the exact workload. Calibration run 2026-10-18 at `095603b8`, clean tree.

| Measure | Calibrated max | Budget | Margin |
|---|---:|---:|---:|
| Rust server tree peak RSS | 15,753,216 B (15.0 MiB) | 50,331,648 B (48 MiB) | 3.2x |
| `/api/health` p95 latency | 1.27 ms | 10 ms | 7.9x |
| `/` (dashboard) p95 latency | 2.33 ms | 15 ms | 6.4x |
| Idle CPU over 5 s | 0.00 s | reported, not budgeted | — |

`tools/check-performance-budget.py` runs `tools/measure-product.py` with a
loopback fixture, three repeats, 20 requests per endpoint and a 5 s idle window,
then fails when the worst repeat exceeds a budget. It is the performance lane of
the acceptance gate, so a gross regression fails `bash tools/acceptance.sh`; the
raw evidence lands in the gitignored `.hub/product-measurement.json`. The bound
catches a leak, a blocked request or runaway polling, not runner noise. Reproduce
with:

```sh
python3 tools/check-performance-budget.py \
  --binary target/debug/ts-server \
  --budget tools/performance-budget.json \
  --output .hub/product-measurement.json
```

Scope limit: the measurement covers the Rust server process tree only. Helper
collectors, Redis, TLS/VPN relays, throughput and whole-machine energy are out of
scope, and hosted CI is a different machine class that does not enforce this
budget. A budget that cannot be measured is `UNVERIFIED`, never a pass.

## Verified at this revision

Each statement that an earlier revision of this file got wrong has a command that
proves or disproves it. The tree statements were verified at `095603b8`; the
hosted statements at `f6580e49`, the commit this record describes (only this
documentation changes after it). Re-run them rather than trusting this prose.

| Statement | Command that proves it |
|---|---|
| The checkout equals its remote-tracking branch and is clean | `git rev-list --left-right --count HEAD...origin/codex/h07p-product`; `git status --porcelain` |
| The tree passes its own lint gate | `cargo clippy --workspace --all-targets --locked -- -D warnings` (also inside `make check`) |
| `docs/prompts/UPGRADE-TS.md` is tracked | `git ls-files docs/prompts/UPGRADE-TS.md` |
| `.delivery/` holds no tracked ledger | `git ls-files .delivery`; `ls -A .delivery` |
| Every `docs/**/*.md` is indexed and marked | `python3 tools/check-framework.py` |
| The CI jobs run green as of that revision | `gh run view 39054428135` (push, `f6580e49`; every job success, aggregate `release-gate` success; the `security-audit` job in that run was later removed) |
| A release dispatch builds and audits without publishing | `gh run view 39054436095` (workflow_dispatch, `f6580e49`; `gates` and `package` success, `publish` skipped, artifact `ts-release-0.0.0-dispatch.f6580e4905ac`) |

Hosted CI for a later revision must be re-checked at that revision. A run at a
different SHA is `STALE`, not evidence for HEAD, and a skipped or not-run lane is
`not_run` in the gate report, never a pass.

## Evidence rules

- Source gate: `make check` — Python reference, deploy scripts and Python tests,
  plus Rust format, clippy with warnings as errors and the workspace test suite.
  Cargo and Python caches resolve to a writable path (`tools/cargo-env.sh`) so the
  gate also runs when the verifier does not own the checkout.
- Acceptance gate: `bash tools/acceptance.sh` — source gate plus the same Rust
  lanes again, the bounded performance budget, the browser journeys for both
  backends when `node_modules` and node are present, and `--full` adds the release
  build. It writes the AEH gate report to `.hub/gate-report.json`, naming the
  contract gates it covered and every lane it did not run.
- Release gate: **the owner's host**. `tools/release-local.sh VERSION` runs the
  source gate, the pinned-toolchain release build, the HTTP smoke, the RustSec
  audit, the package-lifecycle fixtures, two hash-identical `.deb` builds and
  Lintian, then tags and publishes. Hosted CI only re-checks the fresh-machine
  mechanisms and keeps the aggregate `release-gate` context the branch ruleset
  requires; hosted `release.yml` verifies the published assets and rebuilds
  nothing. A release is not "CI green": it is a named commit, a named host, and
  the artifact that host produced.
- A skipped, missing or unavailable check is `UNVERIFIED`; it is never PASS.
- Hosted evidence: after a successful hosted run for the current commit,
  `bash tools/record-hosted-evidence.sh <workflow>` records it in `.hub/hosted-evidence.json`. The Hub
  merges it into a verification record only when it names that exact revision;
  without it `release-check` is `BLOCKED` by "no hosted-runner evidence", which
  is true, not a defect.
