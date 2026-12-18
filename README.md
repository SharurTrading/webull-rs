<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# webull-rs

[![CI](https://github.com/SharurTrading/webull-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/SharurTrading/webull-rs/actions/workflows/ci.yml)
[![MSRV: Rust 1.95.0](https://img.shields.io/badge/MSRV-Rust%201.95.0-blue.svg?logo=rust)](Cargo.toml)
[![license: MIT-0](https://img.shields.io/badge/license-MIT--0-blue.svg)](LICENSE)

> [!WARNING]
> **Work in progress — not ready for live trading.** This project is under active
> development; do not use it to place real orders. Interfaces, protocol coverage,
> and behavior may change without notice.

An independent, unofficial Rust inner client for Webull APIs, maintained by
[SharurTrading](https://github.com/SharurTrading). It is not affiliated with or
endorsed by Webull.

## Product scope

The operator's covered product is **Webull Australia (AU)**: US equities (stocks
and ETFs) with Market, Limit, Stop Loss, and Stop Loss Limit orders; the AU
Trading API's listed instruments, account, order, and trade-event groups; and
the AU Market Data API's US Stocks and ETFs, US Overnight Session, and
order-flow/Footprint permissions with Tick, Snapshot, Quotes, Footprint,
Historical Bars, and MQTT Subscribe/Unsubscribe. Options, futures, crypto, event
contracts, A-share/HK/other markets, and unlisted order types or features are out
of scope until official AU product pages and/or the AU changelog list them.

Endpoint and rate-limit infrastructure remains region-generic, but it does not
extend product scope. The client currently implements auth/token/config/
transport/rate only; product routes are not yet implemented. See
[docs/product-scope.md](docs/product-scope.md) for the full coverage statement,
sources, current status, and changelog review process.

## Builder configuration

`Client::builder` requires both the credentials and an explicit `Endpoints`
deployment; there is no default region. Built-in endpoints also select the
rate-limit defaults for that region and environment, while custom endpoints use
the US production defaults. Where a regional or test value is not published, the
client uses US defaults as a policy fallback, not a provider claim. Rate limits
are not 100% known or consistent between Webull regions; see the
[rate-limit guide](docs/rate-limits.md) for the verified tables, confidence
markers, the exact fallback scope, gaps, and runtime limits. A shared limiter
passed to `.rate_limiter(...)` keeps its own budgets and exit-reserve cap and
takes precedence over these builder defaults.

Clients targeting the same REST origin share process-wide attempt history,
including provider cooldown evidence. Built-in test and production services
have separate origins. Regional defaults and explicit rate/reserve settings
retain their own policy against shared history. Custom HTTPS origin aliases
share that history as well. Supplying `.rate_limiter(...)` selects a caller-owned
limiter. Loopback fixtures use independent pools by default.

The HTTP client disables retries and idle connection reuse. Transport-owned
connection task teardown and intermediate sensitive buffers remain under review
in [issue #2](https://github.com/SharurTrading/webull-rs/issues/2), which blocks
execution readiness.

```rust
use std::time::Duration;

use webull_client::{
    Client, Credentials, Endpoints, Environment, RateLimit, RateLimitConfig, Region,
};

fn main() -> Result<(), webull_client::Error> {
    // Explicit AU deployment: built-in endpoints select AU rate defaults.
    let credentials = Credentials::new("app-key", "app-secret")?;
    let endpoints = Endpoints::new(Region::Au, Environment::Production)?;
    let _client = Client::builder(credentials, endpoints)
        // AU order mutation is 15/1s, so the effective reserve max is 14.
        .max_exit_reserve(14)
        .build()?;

    // Optional full override: start from the AU defaults so unchanged
    // categories keep their selected values, then adjust what your venue needs.
    let limits = RateLimitConfig::for_region(Region::Au, Environment::Production)
        .with_market_data(RateLimit::new(50, Duration::from_secs(60))?)
        .with_max_exit_reserve(10)?;
    let credentials = Credentials::new("app-key", "app-secret")?;
    let endpoints = Endpoints::new(Region::Au, Environment::Production)?;
    let _client = Client::builder(credentials, endpoints)
        .rate_limits(limits)
        .build()?;

    Ok(())
}
```

## Development and verification

An explicitly invoked AU configuration probe uses credentials from the local
environment or `.env`.

```sh
cargo run --example live_auth --features live-tests --locked
```

To verify or reuse a token, append `-- --authenticate` and supply the existing
token through caller-owned `WEBULL_ACCESS_TOKEN` storage. The example prints
only the authentication outcome and expiry, without persisting the token.
Legacy local token-cache cleanup is tracked in
[issue #1](https://github.com/SharurTrading/webull-rs/issues/1).

CI runs the full Rust gate set plus Markdown, SPDX, supply-chain, and secret-scan
checks. The `au-changelog` job compares the latest dated entry in the
[AU changelog](https://developer.webull.com.au/apis/docs/changelog/) (machine
source: [changelog.md](https://developer.webull.com.au/apis/docs/changelog.md))
with `.github/au-changelog-review.json` using
[`scripts/ci/check_au_changelog.py`](scripts/ci/check_au_changelog.py). It runs on
pull requests, pushes to `main`, the weekly schedule (Mondays 06:17 UTC), and
manual dispatch. At this review, the latest AU changelog heading is 2026-12-05
and the review file records `last_reviewed: 2026-12-18`.

The check exits 0 when the reviewed date covers the latest changelog date, 1 when
a newer date requires review, and 2 when the source or review configuration
cannot be fetched, parsed, or validated. Any non-zero exit fails the job; the
check reports both dates and the page/source links. The comparison is date-only:
changes inside an already-reviewed date, same-day changes after review, and edits
that do not add a new date heading are not detected. The weekly check is
periodic, not continuous, so review the changelog page and its current diff
rather than treating a green check as proof that older entries are unchanged.

To review, read every new entry and compare it with
[docs/product-scope.md](docs/product-scope.md), the
[rate-limit guide](docs/rate-limits.md), wire semantics, tests, and fixtures;
update scope, tests, implementation, and docs, then advance `last_reviewed` in
`.github/au-changelog-review.json` in the same reviewed change. Do not bypass the
job or advance the date without review. The monitor's offline tests live in
`tests/ci/test_au_changelog.py` and run without network access or credentials via
`python3 -m unittest discover -s tests/ci -p 'test_*.py'`; the quality CI job
runs them. See [CONTRIBUTING.md](CONTRIBUTING.md) for local checks.

See [AGENTS.md](AGENTS.md) for the repository contract. Licensed under [MIT-0](LICENSE).
