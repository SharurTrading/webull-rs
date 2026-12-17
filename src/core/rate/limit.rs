// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Rate-limit values, categories, and documented Webull defaults.

use std::{fmt, time::Duration};

use thiserror::Error;

use crate::core::error::{ConfigurationError, Error};

/// Hard maximum number of order-mutation requests that may be reserved for exits.
pub const MAX_EXIT_RESERVE: usize = 50;

/// One rolling-window request limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RateLimit {
    max_requests: usize,
    window: Duration,
}

impl RateLimit {
    /// Creates a non-zero rolling-window request limit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when `max_requests` or `window` is
    /// zero, or when the window cannot be represented on the monotonic clock.
    pub fn new(max_requests: usize, window: Duration) -> Result<Self, Error> {
        if max_requests == 0
            || window.is_zero()
            || std::time::Instant::now().checked_add(window).is_none()
        {
            return Err(Error::Configuration(ConfigurationError::InvalidRateLimit));
        }
        Ok(Self {
            max_requests,
            window,
        })
    }

    const fn trusted(max_requests: usize, window: Duration) -> Self {
        Self {
            max_requests,
            window,
        }
    }

    /// Returns the maximum admitted requests in the rolling window.
    #[must_use]
    pub const fn max_requests(self) -> usize {
        self.max_requests
    }

    /// Returns the rolling-window duration.
    #[must_use]
    pub const fn window(self) -> Duration {
        self.window
    }
}

/// Identifies one Webull request category with its own rate budget.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum RateLimitKind {
    /// Market-data requests: 300 requests per 60 seconds.
    MarketData,
    /// Order place, replace, and cancel requests: 600 requests per 60 seconds.
    OrderMutation,
    /// Order-query requests: 2 requests per 2 seconds.
    OrderQuery,
    /// Authentication and token requests: 10 requests per 30 seconds.
    Auth,
}

impl fmt::Display for RateLimitKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::MarketData => "market_data",
            Self::OrderMutation => "order_mutation",
            Self::OrderQuery => "order_query",
            Self::Auth => "auth",
        })
    }
}

/// Rolling-window limits for each Webull request category.
///
/// [`Default`] uses the documented Webull Agent Skills limits: 300 market-data
/// requests per 60 seconds, 600 order place/replace/cancel requests per 60
/// seconds, 2 order-query requests per 2 seconds, and 10 authentication
/// requests per 30 seconds. The exit reserve defaults to zero and applies to
/// the order-mutation budget.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct RateLimitConfig {
    market_data: RateLimit,
    order_mutation: RateLimit,
    order_query: RateLimit,
    auth: RateLimit,
    exit_reserve: usize,
}

impl RateLimitConfig {
    /// Creates a configuration from all four category limits.
    #[must_use]
    pub const fn new(
        market_data: RateLimit,
        order_mutation: RateLimit,
        order_query: RateLimit,
        auth: RateLimit,
    ) -> Self {
        Self {
            market_data,
            order_mutation,
            order_query,
            auth,
            exit_reserve: 0,
        }
    }

    /// Reserves order-mutation capacity for cancellations and closing orders.
    ///
    /// Ordinary order-mutation requests stop below
    /// `order_mutation.max_requests() - reserve`; exit-class requests may use
    /// the full order-mutation limit and share the same rolling window. The
    /// reserve defaults to zero.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when `reserve` exceeds
    /// [`MAX_EXIT_RESERVE`], or when it is not smaller than the order-mutation
    /// request limit.
    pub const fn with_exit_reserve(mut self, reserve: usize) -> Result<Self, Error> {
        if reserve > MAX_EXIT_RESERVE {
            return Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum,
            ));
        }
        if reserve >= self.order_mutation.max_requests {
            return Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity,
            ));
        }
        self.exit_reserve = reserve;
        Ok(self)
    }

    /// Returns the order-mutation capacity reserved for exit requests.
    #[must_use]
    pub const fn exit_reserve(self) -> usize {
        self.exit_reserve
    }

    pub(crate) const fn with_current_exit_reserve(mut self, reserve: usize) -> Self {
        self.exit_reserve = reserve;
        self
    }

    /// Replaces the market-data budget.
    #[must_use]
    pub const fn with_market_data(mut self, limit: RateLimit) -> Self {
        self.market_data = limit;
        self
    }

    /// Replaces the order place/replace/cancel budget.
    #[must_use]
    pub const fn with_order_mutation(mut self, limit: RateLimit) -> Self {
        self.order_mutation = limit;
        self
    }

    /// Replaces the order-query budget.
    #[must_use]
    pub const fn with_order_query(mut self, limit: RateLimit) -> Self {
        self.order_query = limit;
        self
    }

    /// Replaces the authentication budget.
    #[must_use]
    pub const fn with_auth(mut self, limit: RateLimit) -> Self {
        self.auth = limit;
        self
    }

    /// Returns the market-data budget.
    #[must_use]
    pub const fn market_data(self) -> RateLimit {
        self.market_data
    }

    /// Returns the order place/replace/cancel budget.
    #[must_use]
    pub const fn order_mutation(self) -> RateLimit {
        self.order_mutation
    }

    /// Returns the order-query budget.
    #[must_use]
    pub const fn order_query(self) -> RateLimit {
        self.order_query
    }

    /// Returns the authentication budget.
    #[must_use]
    pub const fn auth(self) -> RateLimit {
        self.auth
    }

    pub(crate) const fn limit(self, kind: RateLimitKind) -> RateLimit {
        match kind {
            RateLimitKind::MarketData => self.market_data,
            RateLimitKind::OrderMutation => self.order_mutation,
            RateLimitKind::OrderQuery => self.order_query,
            RateLimitKind::Auth => self.auth,
        }
    }
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            market_data: RateLimit::trusted(300, Duration::from_mins(1)),
            order_mutation: RateLimit::trusted(600, Duration::from_mins(1)),
            order_query: RateLimit::trusted(2, Duration::from_secs(2)),
            auth: RateLimit::trusted(10, Duration::from_secs(30)),
            exit_reserve: 0,
        }
    }
}

/// Refusal returned when a category's rolling window is already full.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{kind} rate limit exceeded; retry after {retry_after:?}")]
pub struct RateLimitExceeded {
    /// Category whose rolling window is full.
    pub kind: RateLimitKind,
    /// Earliest delay after which the next request may fit.
    pub retry_after: Duration,
}
