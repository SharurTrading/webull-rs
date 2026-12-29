// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Async, provider-native Rust client for the Webull `OpenAPI`.
//!
//! The crate owns Webull request signing, authenticated transport, and the
//! token lifecycle (create, verify, check, and reuse). Trading decisions,
//! canonical models, risk, persistence, and presentation belong to consumers.
//! Callers acquire credentials and choose whether to persist a verified token;
//! this crate never reads environment files or writes secrets to disk.
//!
//! Rate budgets for a builder-created limiter are selected from
//! [`RateLimitConfig::for_region`] for a built-in region/environment. Where the
//! provider does not publish a value, the US default for that environment is
//! used: HK, JP, and ZA production authentication uses the US production
//! authentication limit, and every test environment other than US and EU uses
//! the US test defaults. Unqualified custom or unknown endpoints use
//! [`RateLimitConfig::default`], the US production default.
//! Clients targeting the same REST origin share process-wide attempt history
//! and cooldown evidence. Built-in test and production services have separate
//! origins. Regional and explicit rate settings retain their own policies against that history.
//! Callers may supply a separate [`RateLimiter`]. Loopback fixtures have
//! private admission pools. The effective maximum
//! exit reserve is bounded by both the configured maximum and the order-mutation
//! request limit (at most one less than that limit). See `docs/rate-limits.md`
//! for the regional tables and fallback policy.
//!
//! The crate is asynchronous and targets a caller-owned Tokio runtime. It
//! starts no runtime. Each REST request exclusively drives its HTTP connection
//! and uses no automatic retries. Clones share one idle transport slot for
//! eligible persistent HTTP/1.1 connections. Remote hostname resolution is explicit through
//! [`AddressResolver`]. The dependency-memory and runtime boundary is
//! documented in `SECURITY.md`.
//!
//! Webull authenticates each request with a signature (default HMAC-SHA256;
//! explicit Hong Kong legacy compatibility via [`SignatureAlgorithm`]) and,
//! when token checking is enabled for the application, an additional access token
//! obtained through the Webull app 2FA flow. [`Client::authenticate`] runs the
//! documented startup flow: it reads `/openapi/config`, creates or reuses a
//! token, and waits for a pending token to become `NORMAL`.
//!
//! ```no_run
//! use webull_client::{AddressResolver, Client, Credentials, Endpoints, Environment, Region};
//!
//! # async fn example(resolver: impl AddressResolver + 'static) -> Result<(), webull_client::Error> {
//! let credentials = Credentials::new("app-key", "app-secret")?;
//! let endpoints = Endpoints::new(Region::Au, Environment::Production)?;
//! let client = Client::builder(credentials, endpoints).resolver(resolver).build()?;
//! client.authenticate().await?;
//! # Ok(())
//! # }
//! ```
//!
//! The example is `no_run` because authentication contacts Webull. Offline
//! contract tests use [`Endpoints::custom`] with a loopback fixture server.

mod auth;
mod client;
mod core;
pub mod market_data;
pub mod market_stream;
pub mod trade_events;
pub mod trading_account;
pub mod trading_orders;

/// Caller-supplied app key and app secret credentials.
pub use auth::Credentials;
/// Documented Webull signature dialect used by signed requests.
pub use auth::SignatureAlgorithm;
/// Provider token types and authentication outcome.
pub use auth::{AccessToken, ApiConfig, Authentication, TokenStatus, UnknownTokenStatus};
/// Client builder, authenticated operations, and token lifecycle helpers.
pub use client::{Client, ClientBuilder};
/// Untrusted provider text retained in errors with redacted formatting.
pub use core::VenueMessage;
/// Caller-owned hostname resolution and explicit numeric address mappings.
pub use core::{AddressResolver, ResolveError, ResolveFuture, StaticResolver};
/// Time source abstraction for deterministic request signing.
pub use core::{Clock, SystemClock};
/// Client errors, configuration failures, validation failures, and transport categories.
pub use core::{
    ConfigurationError, CredentialField, DecodeFailure, Error, TransportFailure, ValidationError,
};
/// Shared Webull request rate limits and rolling-window admission.
pub use core::{
    DEFAULT_MAX_EXIT_RESERVE, RateLimit, RateLimitConfig, RateLimitExceeded, RateLimitKind,
    RateLimitReason, RateLimiter, RatePermit,
};
/// Webull API region, environment, and endpoint configuration.
pub use core::{Endpoints, Environment, Region};
/// UTC timestamp type used in public clock and token-expiry APIs.
pub use jiff::Timestamp;
/// Calendar date used in inclusive Hong Kong execution history filters.
pub use jiff::civil::Date;
/// Decimal type used for provider prices, money, volumes, and percentages.
pub use rust_decimal::Decimal;
/// Monotonic instant type used for rate-admission deadlines.
pub use tokio::time::Instant;
