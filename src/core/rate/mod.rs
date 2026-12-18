// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull request-rate budgets shared across client clones and threads.
//!
//! [`RateLimiter`] provides FIFO async admission per admission class,
//! deadline-aware permits that can be refunded before sending or committed
//! for an outbound attempt, and the documented Webull category budgets
//! ([`RateLimitConfig::for_region`], with US production
//! [`RateLimitConfig::default`] for custom or unknown endpoints and unpublished
//! regional values).

mod defaults;
mod limit;
mod limiter;

pub use limit::{
    DEFAULT_MAX_EXIT_RESERVE, RateLimit, RateLimitConfig, RateLimitExceeded, RateLimitKind,
    RateLimitReason,
};
pub use limiter::{RateLimiter, RatePermit};
