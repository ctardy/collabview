# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

No version has been released yet. This entry summarises the work done so far, milestone by milestone (see [`docs/milestones.toml`](docs/milestones.toml) and the [README](README.md#project-status)).

### Added

- **Milestone 0, validation**: documented research and read-only probes of the Colab API (subscription tier, eligible GPUs, OAuth for desktop apps, Jupyter through the runtime proxy); findings kept in [`colab-dashboard/CONNAISSANCES.md`](colab-dashboard/CONNAISSANCES.md).
- **Milestone 1, foundation (delivered)**: Rust workspace with checked architecture (`cargo xtask check-arch`), structured JSON logs with secret masking, typed configuration, Google sign-in with OAuth 2.0 (PKCE, loopback) and tokens in the Windows Credential Manager, `collabview-cli login` and `logout`, typed Colab client with a pinned API contract, fake Colab for tests, background task supervisor, state machines, monotonic durations, requirement-to-proof traceability.
- **Milestone 2, read-only screens**: Tauri 2 desktop application with a TypeScript interface without framework, French and English translations, light and dark themes, typed IPC with TypeScript types generated from Rust, error and degraded-mode display; subscription, GPU, runtime and estimated cost screens; `collabview-cli doctor [--json]` diagnostic.
- **Milestone 3, runtime control**: creation and stop of runtimes with confirmation before expensive GPUs, automatic stop on inactivity, CU caps per session and per day, reconciliation with Colab, quota (429) handling, native confirmation dialogs, local metrics without personal data.
- **Milestone 4, projects and prompts (in progress)**: local SQLite database with migrations and recovery; projects with output folder and input files chosen through native dialogs; prompt library with versions, duplication, archiving, diff and parameters rendered as safe Python literals; `collabview-cli export` and `delete-all` (in progress).
- **Milestone 5, execution (in progress)**: Jupyter kernel WebSocket client (minimal RFC 6455, through the single HTTP client), chunked uploads and ranged downloads to the runtime, gated by the runtime supervisor; live output with a bounded hub, gaps on truncation, search and per-window subscriptions; launch form with a single confirmation; artefact collection with SHA-256 checks, publication by hard link, per-run lock and resume after a crash; transfer throughput benchmark in CI. Starting runs on a real runtime is pending the end-to-end trial.
- Open source files: dual licence MIT OR Apache-2.0, contributions under the DCO, README in English and French, contributing guide, security policy, Code of Conduct, issue and pull request templates.

### Removed

- Binary and installer size budget (ENF-PERF-003), by decision of the project owner ([ADR-011](colab-dashboard/specs/adr/ADR-011-pas-de-budget-de-taille.md)).

### Security

- Prompt parameters placed outside an expression position (string, f-string, comment, juxtaposition) and encoding declarations other than UTF-8 are refused, closing two code injection paths found in review (milestone 4).

[Unreleased]: https://github.com/ctardy/collabview/commits/main
