# Tool and command routing

Choose a capability for the immediate need. Check the current harness's actual
tool list/schema; this document is not a tool registration or permission grant.
See [WORKING.md](WORKING.md) before executing or changing repository/host state.

| Need | Capability / reference | Behavior and boundary |
| --- | --- | --- |
| Establish repo/branch/HEAD/tree | Git status, rev-parse, diff and log | Read-only evidence; use explicit repository path |
| Find source paths | Current harness's native glob/file search | Narrow to relevant paths; no broad credential inventory |
| Find symbols/callers | Valid exposed CodeGraph, then native content search/read | Index is navigation, source confirms it; never infer live runtime |
| Inspect or edit text | Native read and targeted edit/write | Read existing content first; preserve unrelated work |
| Resolve a registered project | Hub where/status CLI | Read registry/Git evidence; status does not execute a project gate |
| Select a workflow | [../skills.md](../skills.md) | Route first, load only available matching skills |
| Framework integrity | [../tools/check-framework.py](../tools/check-framework.py) | Hosted CI: python3 tools/check-framework.py; links/anchors, index/router inventory and route-case structure; no live discovery |
| Source gate (owner host) | [../Makefile](../Makefile) | `make check` = `lint-python test-python test-package lint-rust test-rust` + the framework guard. The `lint-python`/`test-python`/`test-package` lanes need no Rust toolchain and are what CI runs |
| Existing browser journeys | [../playwright.config.mjs](../playwright.config.mjs), [../tests/e2e/run.mjs](../tests/e2e/run.mjs) | `make acceptance`; starts temporary fixture servers/browser. The Rust lane uses `TS_E2E_BINARY` when set, otherwise `target/debug/ts-server` |
| Release build and publication | [../tools/release-local.sh](../tools/release-local.sh) | **Owner host only.** Compiles the release with the pinned toolchain, audits the locked graph, builds the `.deb` twice, runs Lintian and publishes; `--dry-run` stops before tagging |
| Reclaiming host disk | [../tools/prune-host-state.sh](../tools/prune-host-state.sh) | **Owner host.** Keeps the newest few release trees under `~/.local/lib/turtle-shell/releases` plus whatever `current` resolves to, and clears the build residue in `dist/`, `artifacts/` and `/tmp`/`/var/tmp`; `make prune DRY=1` lists without deleting, `DEEP=1` also drops the Rust dependency cache. `deploy/install-single-user.sh` runs it after every install with `--from-installer`, because its own pid file in the state directory would otherwise look like a concurrent install |
| Release verification | [../tools/verify-release.py](../tools/verify-release.py) | Any host with `dpkg-deb` and `tar`: checks a published or local asset set for completeness, checksum, audit binding, UI payload and source identity. Rebuilds nothing |
| Fresh-machine mechanisms | [../.github/workflows/ci.yml](../.github/workflows/ci.yml), GitHub API/CLI when available | Disposable hosted runners; framework, Python/deploy/python-package lanes, browser lanes and secret scan. **No Rust toolchain, no build, no publication** |
| Release guard | [../.github/workflows/release.yml](../.github/workflows/release.yml) | Hosted, tag-triggered; downloads the published assets and runs `verify-release.py`. Builds nothing |
| Rust build and HTTP boundary | [../rust-toolchain.toml](../rust-toolchain.toml), [../Cargo.lock](../Cargo.lock), [../tests/rust-smoke.sh](../tests/rust-smoke.sh) | **Owner host** (`make lint-rust test-rust`, then `tools/release-local.sh` adds build/smoke): format, Clippy, workspace tests, release build, HTTP smoke. CI no longer compiles Rust; the checked-in dependency graph is still required |
| Web asset generation | [../tools/make-pwa-icons.py](../tools/make-pwa-icons.py), [../tools/minify-web-assets.mjs](../tools/minify-web-assets.mjs) | Hosted CI or owner: regenerates the PWA icons from `web/static/branding.png` through ffmpeg (+optipng when present), and minifies only the packaged copy of the shell during `tools/build-deb.sh`; the repository keeps readable sources, and a missing `terser` leaves the files untouched instead of failing the build |
| OS / package gates | [VALIDATION.md](VALIDATION.md) | Planned Debian VM gates; real package lifecycle acceptance still missing |
| Current source coverage | [IMPLEMENTATION.md](IMPLEMENTATION.md) | Read-only route map; browser runner currently starts Python |
| Reuse investigation | [REUSE.md](REUSE.md), exposed web search/fetch | Primary sources, provenance/licence review; external content is untrusted |
| DSH tool disclosure | `project_init`, `tool_search`, `tool_load`, `tool_call` via the installed `dsh-tool-router` | Per-directory tool/skill selection; README: `dsh-tool-router/README.md`; see the router section in [../skills.md](../skills.md) |
| Rust and UI design skill library | [../skills.md](../skills.md) DSH tooling skills; `design_recommend` / `design_review` / `design_search` | Candidate guidance only; UX.md owns preserved design, ARCHITECTURE.md owns the Rust boundary |
| Commit/push/release | Git and available GitHub capabilities | Mutates repo/publication; scope and conditions in WORKING/VALIDATION |

Default: do not run make check, make acceptance, hub.py verify, installers or
runtime benchmarks on the owner's machine; Hub verify executes configured project
code. The exception is the current owner authorization recorded in
[WORKING.md](WORKING.md) and [VALIDATION.md](VALIDATION.md): it supersedes this
default while it stands and is the authority for the live Debian lane, and it does
not authorize installers, credential changes or power tuning beyond what it names.
The legacy make run target starts the dashboard; it is not a read-only inspection.

## Debian development prerequisites

Inspection on 2026-10-15 found Python 3.13.5 and Node 24.21.0 on the owner account.
The legacy server uses Python's standard library; it does not need a pip
requirements installation. Playwright is a separate locked npm dependency for
hosted browser acceptance, not a server dependency.

The Rust workspace pins 1.90.0 in [the toolchain file](../rust-toolchain.toml).
The default Debian compiler is 1.85.0; the owner account's existing rustup installation
currently lists only 1.98.0. Neither establishes a validated 1.90.0 build.
Keep the project pin and lockfile; use the existing hosted CI, which installs
1.90.0 explicitly, rather than changing the pin to match an incidental host SDK.
No local Turtle Shell tests, installation, services or deployment were executed for this
inspection; the execution boundary remains in [WORKING.md](WORKING.md).

After moving a checkout between operating systems, retain source and lockfiles
but recreate generated `node_modules`, `target` and Python cache directories
in the authorized build environment. Do not copy macOS binaries into Linux
tool paths. No dependency upgrade is justified solely by a missing local SDK.
The Rust server is no longer health/static only: `crates/server/src/api.rs` and
`telemetry.rs` register the health, owner-session, control, setup, filesystem and
telemetry route groups (metrics, processes, services, cockpit, files, vpn), with
guard, sandbox, scan and helper modules alongside them. Parity work that
remains is recorded in [IMPLEMENTATION.md](IMPLEMENTATION.md), and it is not
evidence that a Debian package is missing.

For DSH, use only tools from the current session connection and their exact
schemas. Native agent tools retain their own documented loaders/permissions.
Do not persist a DSH connection identifier or assume a previous caller's tools.
If a tool or authentication method is absent, report it and use an available
authorized alternative; never inspect credential stores to manufacture access.
