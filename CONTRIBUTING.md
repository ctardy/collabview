# Contributing to collabview

Thank you for your interest in collabview. This document explains how to propose a change and what a change must contain to be accepted.

Please read the [Code of Conduct](CODE_OF_CONDUCT.md) first. To report a vulnerability, do **not** open a public issue: follow [SECURITY.md](SECURITY.md).

## How to contribute

External contributions go through a **fork and a pull request**:

1. For anything beyond a small fix, open an issue first (bug report or feature request) so that the change can be discussed before you write code.
2. Fork the repository and create a branch in your fork.
3. Make your change, with its tests and documentation (see below).
4. Run the [local verification](#local-verification) and make sure everything passes.
5. Sign off every commit ([DCO](#developer-certificate-of-origin-dco)).
6. Open a pull request against `main` and fill in the template.

A maintainer reviews every pull request. Review checks the requirement concerned, the tests (seen red before the code), the absence of swallowed errors, the documentation, and the signed-off commits.

## Platform

Development currently targets **Windows 10 and 11 only**. Linux and macOS are planned by the specification but are not built or tested today. Contributions that bring them back are welcome, but please discuss them in an issue first: they touch the CI, the vault and the installers.

## The specification is in French

The specification lives in [`colab-dashboard/specs/`](colab-dashboard/specs/00-index.md) and is written in **French**, as are most code comments. Issues, pull requests and discussions can be written in English or French.

Every requirement has a stable identifier: `EXF-<DOMAIN>-NNN` (functional) or `ENF-<DOMAIN>-NNN` (non-functional). A behaviour change starts from a requirement: cite the identifier in your pull request, and if the specification does not cover your change, propose the requirement first (in French if you can; a maintainer can help with the wording).

## Rules for code and tests

- **A test named after the requirement.** Each test carries the identifier of the requirement it proves, in lower case: `exf_cfg_001_*`, `enf_err_001_*`, including Vitest tests in `ui/`.
- **Seen red before the code.** Write the test first, run it, and see it fail for the expected reason; only then write the code that makes it pass. For a bug fix, the test reproduces the bug.
- **No swallowed error.** No `unwrap` or `expect` outside tests, no ignored `Result`, no error turned silently into a default value (ENF-ERR-001, enforced by clippy).
- **No `unsafe` code** (ENF-QUA-005).
- **Dependencies.** Every dependency is preceded by a comment that justifies it in its `Cargo.toml`; default features are disabled unless the comment justifies them (ENF-ARC-004). External dependencies are declared once in the root `Cargo.toml`. New licences must be on the allow list of [`deny.toml`](deny.toml).
- **No secret, no personal data.** No token, OAuth client, personal path, IP address or account identifier in code, tests, logs or documentation. Tests use temporary folders, never the real folders of the user (ENF-TST-004).
- **Formatting and lints.** `cargo fmt` and `cargo clippy -D warnings` must be clean.
- **Generated files.** Do not edit `ui/src/ipc/generated/` by hand: after changing an IPC type, run `COLLABVIEW_UPDATE_BINDINGS=1 cargo test -p collabview-app exf_ipc_003`.

## Local verification

**Run the verification locally** before opening a pull request (the template asks you to confirm it); GitHub Actions runs it again on the pull request. The reference list of checks is the workflow [`.github/workflows/ci.yml`](.github/workflows/ci.yml); the commands are explained in the [README](README.md#local-verification).

Build the interface first: the application embeds `ui/dist` at compile time.

```sh
# Interface (in ui/)
cd ui
npm ci --ignore-scripts
npm run typecheck
npm run lint
npm test
npm run build
npm audit
npm run licenses
cd ..

# Workspace (at the repository root)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask check-arch
cargo xtask check-failure-tests
cargo xtask check-workflows
cargo xtask traceability --out traceability.md
cargo deny check
cargo audit
```

Prerequisites: a recent stable Rust (edition 2024) with `rustfmt` and `clippy`, `cargo install cargo-audit cargo-deny --locked`, Node.js 24 and npm, WebView2. End-to-end tests need extra drivers: see the [README](README.md#local-verification).

## Developer Certificate of Origin (DCO)

Contributions are accepted under the [Developer Certificate of Origin 1.1](https://developercertificate.org/). By signing off a commit, you certify that you wrote the change or otherwise have the right to submit it under the licence of the project (MIT OR Apache-2.0).

Sign off every commit with `-s`:

```sh
git commit -s -m "Short description of the change"
```

This adds a line with your name and e-mail address at the end of the commit message:

```text
Signed-off-by: Your Name <your.address@example.org>
```

The name and address must match the author of the commit. To sign off commits you have already made on your branch, use `git rebase --signoff main`, then push your branch again. There is no Contributor License Agreement (CLA).

## Licence

By contributing, you agree that your contributions are dual licensed under the [MIT license](LICENSE-MIT) and the [Apache License, Version 2.0](LICENSE-APACHE), at the choice of the user, without any additional terms or conditions.
