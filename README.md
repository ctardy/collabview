# collabview

**A local desktop dashboard for Google Colab.** collabview is a Rust and Tauri 2 application that gives you one place to use Google Colab GPUs remotely: see your subscription and the GPUs you are eligible for, create and stop runtimes with cost guards, and organise your work into projects and prompts.

[Version française](README.fr.md)

> **Windows only for now.** Development, tests and builds currently target Windows 10 and 11 only (decision of 2026-12-11). Linux and macOS are planned targets of the specification, but nothing is built or tested on them today.

> **Early development.** There is no release yet: the application is built from source. See [Project status](#project-status).

## Commitments

- **Official API only.** collabview calls only documented Google endpoints: the Colab REST API (`colaboratory.googleapis.com`), the Jupyter server of a runtime through the `connectionInfo` of the `Runtime` resource, and Google OAuth 2.0 ([ADR-005](colab-dashboard/specs/adr/ADR-005-api-officielle.md)).
- **No limit circumvented.** No GPU racing, no retry loop on a refused runtime creation, no keep-alive or artificial activity, no multiple accounts. Quotas and eligibility are shown as Colab reports them.
- **Not affiliated with Google.** collabview is an independent open source project. It is not affiliated with, endorsed or sponsored by Google LLC. Google and Colab are trademarks of Google LLC.

## Features

What the application does today (milestones 1 to 4, see [Project status](#project-status)):

- **Google sign-in** with OAuth 2.0 for desktop apps (PKCE, loopback redirect on `127.0.0.1`, browser of the system). Tokens are stored in the Windows Credential Manager, never in a file.
- **Subscription and GPUs**: subscription tier, runtime types (CPU and GPUs) with eligibility, estimated cost in compute units (CU) per hour. CU rates are estimates, clearly labelled: Colab exposes no official balance or rate.
- **Runtimes**: list, create and stop runtimes; confirmation before expensive GPUs; automatic stop on inactivity; CU caps per session and per day; periodic reconciliation with the runtimes that really exist on Colab.
- **Projects and prompts**: local projects with an output folder and input files chosen through native dialogs; a prompt library with versions, duplication, archiving, diff, and a parameter schema rendered as safe Python literals.
- **Command line** (`collabview-cli`): `login`, `logout`, `doctor [--json]` (read-only diagnostic, no secret in the report); `export` and `delete-all` are being added with milestone 4.
- **Interface**: French and English, light and dark themes, typed IPC between the webview and Rust, explicit error and degraded-mode display.

Planned (not available yet): running code on a runtime with live output and retrieval of produced files (milestone 5), a first real use case (milestone 6), hardening, signed installers and automatic updates (milestone 7).

The first real use case is generic: **produce a printable figurine from photos** (an open source image-to-3D model run on a Colab GPU), described in [the validation recipe](colab-dashboard/specs/14-recette-figurine.md). The application adds no feature specific to it: everything goes through generic projects, prompts and runs.

## Project status

Read from [`docs/milestones.toml`](docs/milestones.toml) and the repository history (2026-12-12):

| Milestone | Scope | Status |
|---|---|---|
| 1 | Foundation: workspace, logs, configuration, OAuth and vault, typed Colab client, fake Colab | **Delivered**: listed in `docs/milestones.toml`, every MUST requirement has its proof (`cargo xtask traceability`) |
| 2 | Read-only screens: subscription, GPUs, runtimes, estimated costs | Implemented, not yet declared in `docs/milestones.toml` |
| 3 | Runtime control: create, stop, auto-stop, CU caps, reconciliation | Implemented, not yet declared in `docs/milestones.toml` |
| 4 | SQLite database, projects, prompt library, history | In progress (projects and prompts done) |
| 5 | Code execution, live output, file retrieval | Not started |
| 6 | First real use case (image to 3D) | Not started |
| 7 | Hardening, end-to-end tests, signed binaries, version 1.0 | Not started |

The `traceability` check fails as soon as a MUST requirement of a milestone listed in `docs/milestones.toml` has no proof of its type.

## Build from source

Prerequisites:

- Windows 10 or 11, with WebView2 (preinstalled on both);
- a recent stable Rust (edition 2024), with `rustfmt` and `clippy`;
- `cargo-audit` and `cargo-deny` for the supply-chain checks (`cargo install cargo-audit cargo-deny --locked`);
- Node.js 24 and npm, for the interface.

The application embeds `ui/dist` at compile time: build the interface **before** any `cargo` command that compiles `collabview-app` (`clippy`, `build`, `test --workspace`).

```sh
cd ui
npm ci --ignore-scripts
npm run build
cd ..
cargo run -p collabview-app
```

### Google OAuth client

Until a client verified by Google is provided by the project (required before any public 1.0, [ADR-009](colab-dashboard/specs/adr/ADR-009-client-oauth-utilisateur.md)), each user brings their own OAuth client: create a Google Cloud project, enable the Colab API, add your account as a test user, create an OAuth client of type "Desktop", then enter it in the setup assistant of the application or run `collabview-cli login --client-file <client.json>`. Details: [05, authentication and secrets](colab-dashboard/specs/05-authentification-secrets.md).

## Local verification

The same verification runs on GitHub Actions (Windows runner) for every push to `main` and every pull request; see [`.github/workflows/ci.yml`](.github/workflows/ci.yml). Run it locally before pushing.

Interface (in `ui/`):

| Command | Purpose |
|---|---|
| `npm ci --ignore-scripts` | Install exactly what `package-lock.json` pins (ENF-SUP-003) |
| `npm run typecheck` | Strict TypeScript, `tsc --noEmit` (ENF-QUA-002) |
| `npm run lint` | Forbidden HTML APIs (ENF-UIS-003), no hard-coded displayed text (ENF-I18N-001) |
| `npm test` | Component tests (Vitest, happy-dom) |
| `npm run build` | Build into `ui/dist` |
| `npm audit` / `npm run licenses` | Security advisories, licences (same allow list as `deny.toml`) |

Workspace (at the repository root):

| Command | Purpose |
|---|---|
| `cargo fmt --all -- --check` | Formatting (ENF-QUA-001) |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Lints, including the ban on swallowed errors (ENF-ERR-001) |
| `cargo test --workspace --locked` | Tests |
| `cargo xtask check-arch` | Dependencies between crates, I/O crates, HTTP client, dependency comments, `unsafe`, injected folders, no webview and no unlisted program launch (ENF-ARC, ENF-QUA-005, ENF-TST-004, EXF-AUTH-005) |
| `cargo xtask check-failure-tests` | One integration or e2e test per failure mode of spec 10 §1, at the milestone of the row (ENF-TST-008) |
| `cargo xtask check-workflows` | Pinned actions, permissions, `--locked`, `npm ci --ignore-scripts`, lock files present (ENF-SUP-003, ENF-SUP-005) |
| `cargo xtask traceability --out traceability.md` | Requirement-to-proof matrix (ENF-TST-002) |
| `cargo deny check` / `cargo audit` | Licences, bans, sources, security advisories (ENF-SUP-001, ENF-SUP-002) |

Test build (banner "test build", folders injectable with `--config-dir` and `--data-dir`): `cargo run -p collabview-app --features test-fakes -- --config-dir <folder> --data-dir <folder>`.

End-to-end tests (ENF-UIS-001, ENF-UIS-004, ENF-ACC-005) run on the release test binary (`cargo build --release --locked --features test-fakes -p collabview-app`): `cargo test --locked -p collabview-app --test e2e -- --ignored --test-threads=1`, with `E2E_COLLABVIEW_APP` (path of the binary), `E2E_TAURI_DRIVER` (`cargo install tauri-driver --version 2.2.0 --locked`) and `E2E_MSEDGEDRIVER` (msedgedriver at the **exact** version of the WebView2 runtime of the machine, read from the registry; download `https://msedgedriver.microsoft.com/<version>/edgedriver_win64.zip`).

TypeScript types generated from Rust: after changing an IPC type, run `COLLABVIEW_UPDATE_BINDINGS=1 cargo test -p collabview-app exf_ipc_003` (the test fails otherwise, EXF-IPC-003).

## Architecture in brief

| Path | Content |
|---|---|
| `crates/core` | Domain: entities, invariants and ports (traits), no I/O |
| `crates/engine` | Application services: configuration, structured logs, clock, supervisor, runtime control, `doctor` |
| `crates/colab-api` | Typed Colab client, pinned copy of the API contract |
| `crates/auth` | OAuth 2.0 (PKCE, loopback) and vault (Windows Credential Manager) |
| `crates/store` | SQLite persistence and migrations |
| `crates/updater` | Self-made updater (milestone 7, [ADR-004](colab-dashboard/specs/adr/ADR-004-updater-maison.md)) |
| `crates/cli` | Command line `collabview-cli` |
| `crates/app` | Tauri 2 desktop application: IPC commands, webview security (`tauri.conf.json`, `capabilities/`) |
| `crates/testkit` | Fake Colab, simulated clock, log capture (tests only) |
| `ui/` | Interface: TypeScript without framework, Vite; `src/ipc/generated/` holds types generated from Rust (do not edit) |
| `xtask/` | Repository checks: architecture, traceability, workflows, failure tests |
| `colab-dashboard/specs/` | Specification (in French): requirements, ADRs, reviews |
| `docs/` | Delivered milestones, evidence, performance budgets, manual procedures |

The specification entry point is [`colab-dashboard/specs/00-index.md`](colab-dashboard/specs/00-index.md); the crate layout is described in [02, architecture](colab-dashboard/specs/02-architecture.md) §2. Every requirement has an identifier (`EXF-…` functional, `ENF-…` non-functional) and every test is named after the requirement it proves.

## Privacy

- **Everything is local.** Configuration, logs, the SQLite database and produced files stay on your machine. The application sends data only to Google (OAuth and Colab).
- **Secrets in the Windows vault.** OAuth tokens are kept in the Windows Credential Manager and wiped from memory after use; they never appear in files, logs or `doctor` reports.
- **No telemetry.** Metrics are computed locally and never sent anywhere. Checking for updates (milestone 7) is specified as opt-in.
- **Your data, your control.** `collabview-cli export` writes a complete export and `collabview-cli delete-all` removes all local data (milestone 4, in progress).

## Documentation

- [Contributing](CONTRIBUTING.md) (DCO, test rules, verification commands)
- [Security policy](SECURITY.md)
- [Code of Conduct](CODE_OF_CONDUCT.md)
- [Changelog](CHANGELOG.md)
- [Specification index](colab-dashboard/specs/00-index.md) and [architecture decisions](colab-dashboard/specs/adr/) (in French)
- [Requirements document](colab-dashboard/CAHIER_DES_CHARGES.md) and [comparison of existing projects](colab-dashboard/ANALYSE.md) (in French)
- [Knowledge base on the Colab API](colab-dashboard/CONNAISSANCES.md) (in French): observed behaviours and pitfalls
- [Performance budgets](docs/perf-budgets.md)

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions. Contributions are accepted under the [Developer Certificate of Origin](CONTRIBUTING.md#developer-certificate-of-origin-dco).
