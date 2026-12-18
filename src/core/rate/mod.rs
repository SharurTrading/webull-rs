// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull request-rate budgets shared across client clones and threads.
//!
//! [`RateLimiter`] provides FIFO async admission per admission class,
//! deadline-aware permits that can be refunded before sending or committed
//! for an outbound attempt, and the documented Webull category budgets
//! ([`RateLimitConfig::for_region`] for built-in deployments, with US production
//! [`RateLimitConfig::default`] for custom or unknown endpoints and unpublished
//! production values, and US test defaults for unpublished test environments).

mod defaults;
mod limit;
mod limiter;
mod pool;

pub use limit::{
    DEFAULT_MAX_EXIT_RESERVE, RateLimit, RateLimitConfig, RateLimitExceeded, RateLimitKind,
    RateLimitReason,
};
pub use limiter::{RateLimiter, RatePermit};
