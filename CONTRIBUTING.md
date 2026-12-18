<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Contributing

> Follow the repository contract and run the local verification gates before submitting a change.

Read [AGENTS.md](AGENTS.md) before changing code. This repository is an independent
Webull inner client; consuming application policy does not belong here.
Follow the [Markdown style guide](docs/markdown-style-guide.md) for documentation
changes.

## Local checks

The checked-in toolchain installs Rust, Clippy, and rustfmt. Local checks are:

```sh
python3 -m unittest discover -s tests/ci -p 'test_*.py'
cargo fmt --all -- --check
bash scripts/ci/check_spdx_headers.sh
cargo clippy --all-targets --all-features --locked -- \
  -D warnings \
  -D clippy::pedantic \
  -D clippy::await_holding_lock \
  -D clippy::expect_used \
  -D clippy::unwrap_used
cargo nextest run --all-targets --all-features --locked --no-fail-fast
cargo test --doc --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps --locked
cargo package --locked
cargo deny --locked check
cargo audit --file Cargo.lock --deny warnings
npx --yes markdownlint-cli2@0.23.3
node --test tests/ci/markdown_style.test.mjs
gitleaks git --no-banner --redact --log-opts="--all" .
```

Install `cargo-deny`, `cargo-audit`, `cargo-nextest`, Gitleaks, and Node.js
separately when running their checks locally; CI pins its tool versions.
Package verification requires a clean checkout. Before the first commit,
`cargo package --locked --allow-dirty` can validate local work without publishing
anything.

## Changelog review

The AU changelog monitor's offline tests are the Python unittest command above.
To compare the live AU changelog with `.github/au-changelog-review.json`, run
`python3 scripts/ci/check_au_changelog.py`; it uses no credentials. CI runs it in
the `au-changelog` job on pull requests, main pushes, the weekly schedule, and
manual dispatch. A newer changelog date or a fetch/config/format failure fails
the job. Update `last_reviewed` only after reviewing the new entries and the
affected scope, protocol, fixtures, and tests.

## Pre-commit hook

Optionally enable the formatting/Clippy pre-commit hook:

```sh
git config core.hooksPath hooks
```

## Pull requests

Use synthetic fixtures and local mock servers. Live provider access does not belong
in ordinary tests. Describe validation and relevant protocol sources in every PR;
disclose AI authorship with the exact model name when applicable.
