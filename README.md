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

```rust
use std::time::Duration;

use webull_client::{
    Client, Credentials, Endpoints, Environment, RateLimit, RateLimitConfig, Region,
};

fn main() -> Result<(), webull_client::Error> {
    // Explicit deployment: built-in endpoints select regional rate defaults.
    let credentials = Credentials::new("app-key", "app-secret")?;
    let endpoints = Endpoints::new(Region::Us, Environment::Production)?;
    let _client = Client::builder(credentials, endpoints)
        // Optional cap for the exit reserve of the limiter this builder creates.
        .max_exit_reserve(25)
        .build()?;

    // Optional full override: start from the regional defaults so unchanged
    // categories keep their selected values, then adjust what your venue needs.
    let limits = RateLimitConfig::for_region(Region::Us, Environment::Production)
        .with_market_data(RateLimit::new(50, Duration::from_secs(60))?)
        .with_max_exit_reserve(10)?;
    let credentials = Credentials::new("app-key", "app-secret")?;
    let endpoints = Endpoints::new(Region::Us, Environment::Production)?;
    let _client = Client::builder(credentials, endpoints)
        .rate_limits(limits)
        .build()?;

    Ok(())
}
```

See [AGENTS.md](AGENTS.md) for the repository contract. Licensed under [MIT-0](LICENSE).
