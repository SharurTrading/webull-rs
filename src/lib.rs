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
//! The crate is asynchronous and targets a caller-owned Tokio runtime. It
//! spawns no background tasks, starts no runtime, and performs no automatic
//! retries.
//!
//! Webull authenticates each request with an HMAC-SHA256 signature and, when
//! token checking is enabled for the application, an additional access token
//! obtained through the Webull app 2FA flow. [`Client::authenticate`] runs the
//! documented startup flow: it reads `/openapi/config`, creates or reuses a
//! token, and waits for a pending token to become `NORMAL`.
//!
//! ```no_run
//! use webull_client::{Client, Credentials, Endpoints, Environment, Region};
//!
//! # async fn example() -> Result<(), webull_client::Error> {
//! let credentials = Credentials::new("app-key", "app-secret")?;
//! let endpoints = Endpoints::new(Region::Us, Environment::Production)?;
//! let client = Client::builder(credentials, endpoints).build()?;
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

/// Caller-supplied app key and app secret credentials.
pub use auth::Credentials;
/// Provider token types and authentication outcome.
pub use auth::{AccessToken, ApiConfig, Authentication, TokenStatus};
/// Client builder, authenticated operations, and token lifecycle helpers.
pub use client::{Client, ClientBuilder};
/// Untrusted provider text retained in errors with redacted formatting.
pub use core::VenueMessage;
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
/// Decimal type used for provider prices, money, volumes, and percentages.
pub use rust_decimal::Decimal;
/// Monotonic instant type used for rate-admission deadlines.
pub use tokio::time::Instant;
