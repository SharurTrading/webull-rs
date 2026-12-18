<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# webull-rs

> A provider-native Rust client for Webull's regional OpenAPI.

[![CI workflow status](https://github.com/SharurTrading/webull-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/SharurTrading/webull-rs/actions/workflows/ci.yml)

An independent, unofficial Rust inner client for Webull APIs, maintained by
[SharurTrading](https://github.com/SharurTrading). It is not affiliated with or
endorsed by Webull. The minimum supported Rust version is
[1.95.0](Cargo.toml).

> [!WARNING]
> **Pre-release — live execution verification pending.** The regional product
> contracts use deterministic fixtures; read-only live market-data probes have
> been performed in AU. Live order execution requires a separately authorized demo test.
> Remaining live verification is tracked in [issue #3](https://github.com/SharurTrading/webull-rs/issues/3).

## Product scope

The client targets all twelve documented Webull regions. The **Webull Australia
(AU)** catalogue determines the supported product families. The product modules
use the selected region's documented endpoints, wire formats and capabilities
where available.

| Area | Supported surface | Contract |
| --- | --- | --- |
| HTTP market data | US stocks and ETFs, overnight session and order-flow permissions; tick, snapshot, quotes, Footprint and historical bars | [Market data HTTP](docs/market-data-http.md) |
| Streaming market data | Secure MQTT subscribe and unsubscribe | [Market data streaming](docs/market-data-streaming.md) |
| Trading | Instruments, accounts and the US stock/ETF order lifecycle; Market, Limit, Stop Loss and Stop Loss Limit | [Stock order operations](docs/trading-orders.md) |
| Trade events | gRPC and SSE | [Trade events](docs/trade-events.md) |

Options, futures, crypto, event contracts, A-share/HK/other markets, and
unlisted order types or features are out of scope until official AU product
pages and/or the AU changelog list them. See the
[product scope](docs/product-scope.md) for regional coverage, verification status,
sources and the changelog review process.

## Builder configuration

`Client::builder` requires both the credentials and an explicit `Endpoints`
deployment; there is no default region. Built-in endpoints also select the
rate-limit defaults for that region and environment, while unqualified custom
endpoints use the US production defaults. `Endpoints::custom_for_region`
declares the dialect and rates for an explicit trusted deployment or synthetic
fixture; an unqualified custom endpoint retains the original AU wire dialect.
Where a regional or test value is not published, the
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

`Client::connect_market_stream` and `Client::subscribe_trade_events` choose the
documented service hosts for the region and environment of a built-in REST
deployment. Use `MarketStreamEndpoint::for_region` and
`TradeEventEndpoint::for_region` when resolving those hosts before the runtime.
Explicit REST deployments also require explicit stream/event endpoints via the
respective `*_at` methods.

Build a `Client` once and reuse it. Its clones share the TLS configuration,
credentials, authentication state, rate-limit budgets and one idle HTTP/1.1
transport. Each REST request exclusively owns its connection during the
exchange. Overlapping admitted requests can open independent connections.
Connection reuse, cancellation, deadlines and the local performance measurements
are described in the [REST transport guide](docs/rest-transport.md).
Remote endpoint resolution is caller-owned through `ClientBuilder::resolver`.
Supply a `StaticResolver` with pre-resolved addresses or an `AddressResolver`
implementation owned by the consuming runtime. The live examples resolve
their chosen hosts before starting Tokio. The audited dependency-memory
boundary is described in [SECURITY.md](SECURITY.md).

The official SDK's HMAC-SHA256 authentication is the default everywhere.
For Hong Kong credentials using the region's documented legacy signing dialect,
explicitly select `SignatureAlgorithm::HmacSha1Legacy` through the builder.
Other deployments reject that setting before sending a request.

The following illustrative function shows both the regional defaults and a full
rate-limit override.

```rust
use std::time::Duration;

use webull_client::{
    AddressResolver, Client, Credentials, Endpoints, Environment, RateLimit,
    RateLimitConfig, Region,
};

fn build_clients(resolver: impl AddressResolver + Clone + 'static) -> Result<(), webull_client::Error> {
    // Explicit AU deployment: built-in endpoints select AU rate defaults.
    let credentials = Credentials::new("app-key", "app-secret")?;
    let endpoints = Endpoints::new(Region::Au, Environment::Production)?;
    let _client = Client::builder(credentials, endpoints)
        .resolver(resolver.clone())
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
        .resolver(resolver)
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
token through caller-owned `WEBULL_ACCESS_TOKEN` storage. For the local probes
only, the operator can opt into reusing and saving the ignored mode-0600 test
file `.webull-token.json` by setting `WEBULL_TEST_TOKEN_CACHE=1`. The authentication
probe prints only the authentication outcome and expiry. Production token storage
belongs to the consuming client, and library APIs never read or write the cache.

Run the read-only market data probe with the same credentials and optional
test-only cache. Append `-- --stream` to exercise MQTT subscriptions and
explicit cleanup.

```sh
WEBULL_TEST_TOKEN_CACHE=1 cargo run --example live_market_data --features live-tests --locked
```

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
runs them. See [CONTRIBUTING.md](CONTRIBUTING.md) for local checks and the
[Markdown style guide](docs/markdown-style-guide.md) for documentation changes.

See [AGENTS.md](AGENTS.md) for the repository contract. Licensed under [MIT-0](LICENSE).
