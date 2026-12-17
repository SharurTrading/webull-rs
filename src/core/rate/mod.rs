// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull request-rate budgets shared across client clones and threads.

mod limit;
mod limiter;

pub use limit::{MAX_EXIT_RESERVE, RateLimit, RateLimitConfig, RateLimitExceeded, RateLimitKind};
pub use limiter::RateLimiter;
