// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Rate-limit values, categories, and documented Webull defaults.

use std::{fmt, time::Duration};

use thiserror::Error;
use tokio::time::Instant;

use crate::core::error::{ConfigurationError, Error};

/// Default maximum number of order-mutation requests that may be reserved for
/// exits.
///
/// [`RateLimitConfig::default`] uses this value for
/// [`RateLimitConfig::max_exit_reserve`]; [`RateLimitConfig::with_max_exit_reserve`]
/// can replace it per configuration. A reserve must also be strictly smaller
/// than the order-mutation request limit; see
/// [`RateLimitConfig::with_exit_reserve`].
pub const DEFAULT_MAX_EXIT_RESERVE: usize = 50;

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
    /// zero, or when the window cannot be represented on the monotonic clock
    /// used for admission.
    pub fn new(max_requests: usize, window: Duration) -> Result<Self, Error> {
        if max_requests == 0 || window.is_zero() || Instant::now().checked_add(window).is_none() {
            return Err(Error::Configuration(ConfigurationError::InvalidRateLimit));
        }
        Ok(Self {
            max_requests,
            window,
        })
    }

    /// Builds a limit from the repository's checked-in constant tables.
    ///
    /// Callers must pass non-zero requests and a representable non-zero window;
    /// the default/regional tables are covered by tests.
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

// Documented provider budgets for `RateLimitConfig::for_region` in
// `defaults.rs`. These are the only callers of the unchecked `trusted`
// constructor; the region/environment table is covered by `defaults.rs` tests.
pub(super) const RATE_1_1: RateLimit = RateLimit::trusted(1, Duration::from_secs(1));
pub(super) const RATE_2_2: RateLimit = RateLimit::trusted(2, Duration::from_secs(2));
pub(super) const RATE_10_10: RateLimit = RateLimit::trusted(10, Duration::from_secs(10));
pub(super) const RATE_10_30: RateLimit = RateLimit::trusted(10, Duration::from_secs(30));
pub(super) const RATE_15_1: RateLimit = RateLimit::trusted(15, Duration::from_secs(1));
pub(super) const RATE_30_60: RateLimit = RateLimit::trusted(30, Duration::from_secs(60));
pub(super) const RATE_40_2: RateLimit = RateLimit::trusted(40, Duration::from_secs(2));
pub(super) const RATE_40_10: RateLimit = RateLimit::trusted(40, Duration::from_secs(10));
pub(super) const RATE_60_60: RateLimit = RateLimit::trusted(60, Duration::from_secs(60));
pub(super) const RATE_150_10: RateLimit = RateLimit::trusted(150, Duration::from_secs(10));
pub(super) const RATE_300_60: RateLimit = RateLimit::trusted(300, Duration::from_secs(60));
pub(super) const RATE_600_60: RateLimit = RateLimit::trusted(600, Duration::from_secs(60));

/// Identifies one Webull request category with its own rate budget.
///
/// The limits for each category are selected by the [`RateLimitConfig`] used by
/// the limiter: built-in deployments use [`RateLimitConfig::for_region`], while
/// [`RateLimitConfig::default`] is the US production default for custom or
/// unknown endpoints. Unpublished regional values follow the documented US
/// fallback policy for their environment. Provider per-endpoint, region, and
/// environment limits differ; see `docs/rate-limits.md` and the provider
/// references.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum RateLimitKind {
    /// Market-data requests.
    MarketData,
    /// Streaming HTTP subscribe and unsubscribe requests.
    MarketStreaming,
    /// Stock instrument profile queries.
    Instruments,
    /// Account discovery requests.
    AccountList,
    /// Account balance queries.
    AccountBalance,
    /// Account position queries.
    AccountPositions,
    /// Order preview requests; these do not place an order.
    OrderPreview,
    /// Order place, replace, and cancel requests.
    OrderMutation,
    /// Order-query requests.
    OrderQuery,
    /// Authentication and token requests.
    Auth,
}

impl fmt::Display for RateLimitKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::MarketData => "market_data",
            Self::MarketStreaming => "market_streaming",
            Self::Instruments => "instruments",
            Self::AccountList => "account_list",
            Self::AccountBalance => "account_balance",
            Self::AccountPositions => "account_positions",
            Self::OrderPreview => "order_preview",
            Self::OrderMutation => "order_mutation",
            Self::OrderQuery => "order_query",
            Self::Auth => "auth",
        })
    }
}

impl RateLimitKind {
    pub(super) const ALL: [Self; 10] = [
        Self::MarketData,
        Self::MarketStreaming,
        Self::Instruments,
        Self::AccountList,
        Self::AccountBalance,
        Self::AccountPositions,
        Self::OrderPreview,
        Self::OrderMutation,
        Self::OrderQuery,
        Self::Auth,
    ];

    pub(super) const fn index(self) -> usize {
        match self {
            Self::MarketData => 0,
            Self::MarketStreaming => 1,
            Self::Instruments => 2,
            Self::AccountList => 3,
            Self::AccountBalance => 4,
            Self::AccountPositions => 5,
            Self::OrderPreview => 6,
            Self::OrderMutation => 7,
            Self::OrderQuery => 8,
            Self::Auth => 9,
        }
    }
}

/// Rolling-window limits for each Webull request category.
///
/// Budgets are selected by region and deployment environment. Endpoints with
/// declared regional metadata use [`Self::for_region`], which implements the documented
/// regional/environment table from `docs/rate-limits.md` (sources include the
/// [US rate-limit reference](https://developer.webull.com/apis/docs/rate-limits/),
/// the [EU rate-limit reference](https://developer.webull.eu/apis/docs/rate-limits/),
/// the regional trade API overviews, and the Webull Agent Skills pages for
/// authentication where published). `ClientBuilder` selects these defaults for
/// the endpoint it is given; unqualified custom endpoints use [`Default`].
///
/// [`Default`] is the US production configuration: 60 market-data requests per
/// 60 seconds, 600 order-mutation requests per 60 seconds, 2 order-query
/// requests per 2 seconds, and 10 authentication requests per 10 seconds. It is
/// used for unqualified custom endpoints and as the policy fallback wherever a
/// region or value is unpublished. Unpublished values use the US default for
/// the environment: HK, JP, and ZA authentication use the US `10/10s` auth
/// limit in production and test, and test environments other than US and EU
/// use the US test defaults (30/60s market, order mutation, and order query;
/// 10/10s auth). Test/sandbox budgets are generally lower than production; the
/// US and EU test tables are documented explicitly by [`Self::for_region`].
/// Provider limits differ by endpoint, region, and environment; callers
/// targeting a venue whose published limits differ from the table must
/// configure explicit limits for that deployment.
///
/// The exit reserve defaults to zero and applies to the order-mutation budget.
/// The maximum exit reserve defaults to `DEFAULT_MAX_EXIT_RESERVE` (50) and is
/// configurable with [`Self::with_max_exit_reserve`]. Every constructor rejects
/// a reserve that exceeds the configured maximum or is not smaller than the
/// order-mutation request limit, so ordinary order-mutation capacity is always
/// positive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct RateLimitConfig {
    market_data: RateLimit,
    market_streaming: RateLimit,
    instruments: RateLimit,
    account_list: RateLimit,
    account_balance: RateLimit,
    account_positions: RateLimit,
    order_preview: RateLimit,
    order_mutation: RateLimit,
    order_query: RateLimit,
    auth: RateLimit,
    exit_reserve: usize,
    max_exit_reserve: usize,
}

impl RateLimitConfig {
    /// Creates a configuration from the original four category limits.
    ///
    /// The four arguments are positional in the order market data, order
    /// mutation, order query, then authentication. When the caller does not
    /// have all four values at hand or the distinction is easy to transpose,
    /// prefer the named `with_*` category setters. The exit reserve defaults to
    /// zero and the maximum exit reserve defaults to `DEFAULT_MAX_EXIT_RESERVE`.
    /// The remaining categories use the US production fallback until set with
    /// their named setters; use [`Self::for_region`] for regional defaults.
    #[must_use]
    pub const fn new(
        market_data: RateLimit,
        order_mutation: RateLimit,
        order_query: RateLimit,
        auth: RateLimit,
    ) -> Self {
        Self {
            market_data,
            market_streaming: RATE_60_60,
            instruments: RATE_60_60,
            account_list: RATE_10_30,
            account_balance: RATE_2_2,
            account_positions: RATE_2_2,
            order_preview: RATE_150_10,
            order_mutation,
            order_query,
            auth,
            exit_reserve: 0,
            max_exit_reserve: DEFAULT_MAX_EXIT_RESERVE,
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
    /// [`Self::max_exit_reserve`] (default `DEFAULT_MAX_EXIT_RESERVE`, 50), or
    /// when it is not smaller than the order-mutation request limit.
    pub fn with_exit_reserve(mut self, reserve: usize) -> Result<Self, Error> {
        validate_exit_reserve(self.order_mutation, self.max_exit_reserve, reserve)
            .map_err(ExitReserveViolation::into_error)?;
        self.exit_reserve = reserve;
        Ok(self)
    }

    /// Replaces the maximum exit reserve accepted by [`Self::with_exit_reserve`]
    /// and [`crate::RateLimiter::set_exit_reserve`].
    ///
    /// The default maximum is `DEFAULT_MAX_EXIT_RESERVE` (50). The current exit
    /// reserve is not changed, and a value below the current reserve is
    /// rejected rather than clamped. A configured maximum may be lower or
    /// higher than the order-mutation request limit; the reserve itself is
    /// always validated against both the configured maximum and the
    /// order-mutation limit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when the current exit reserve exceeds
    /// `max_exit_reserve`.
    pub fn with_max_exit_reserve(mut self, max_exit_reserve: usize) -> Result<Self, Error> {
        if self.exit_reserve > max_exit_reserve {
            return Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum,
            ));
        }
        self.max_exit_reserve = max_exit_reserve;
        Ok(self)
    }

    /// Returns the order-mutation capacity reserved for exit requests.
    #[must_use]
    pub const fn exit_reserve(self) -> usize {
        self.exit_reserve
    }

    /// Returns the maximum exit reserve configured for this configuration.
    #[must_use]
    pub const fn max_exit_reserve(self) -> usize {
        self.max_exit_reserve
    }

    /// Replaces the market-data budget.
    #[must_use]
    pub const fn with_market_data(mut self, limit: RateLimit) -> Self {
        self.market_data = limit;
        self
    }

    /// Replaces the independent streaming subscribe/unsubscribe HTTP budget.
    #[must_use]
    pub const fn with_market_streaming(mut self, limit: RateLimit) -> Self {
        self.market_streaming = limit;
        self
    }

    /// Replaces the stock instrument profile query budget.
    #[must_use]
    pub const fn with_instruments(mut self, limit: RateLimit) -> Self {
        self.instruments = limit;
        self
    }

    /// Replaces the account discovery budget.
    #[must_use]
    pub const fn with_account_list(mut self, limit: RateLimit) -> Self {
        self.account_list = limit;
        self
    }

    /// Replaces the account balance query budget.
    #[must_use]
    pub const fn with_account_balance(mut self, limit: RateLimit) -> Self {
        self.account_balance = limit;
        self
    }

    /// Replaces the account position query budget.
    #[must_use]
    pub const fn with_account_positions(mut self, limit: RateLimit) -> Self {
        self.account_positions = limit;
        self
    }

    /// Replaces the order preview budget.
    #[must_use]
    pub const fn with_order_preview(mut self, limit: RateLimit) -> Self {
        self.order_preview = limit;
        self
    }

    /// Replaces the order place/replace/cancel budget.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when the current exit reserve is not
    /// smaller than `limit.max_requests()` or exceeds the configured maximum
    /// exit reserve. The reserve is never lowered or reset to make the
    /// replacement fit.
    pub const fn with_order_mutation(mut self, limit: RateLimit) -> Result<Self, Error> {
        match validate_exit_reserve(limit, self.max_exit_reserve, self.exit_reserve) {
            Ok(()) => {
                self.order_mutation = limit;
                Ok(self)
            }
            Err(violation) => Err(violation.into_error()),
        }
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

    /// Returns the streaming subscribe/unsubscribe HTTP budget.
    #[must_use]
    pub const fn market_streaming(self) -> RateLimit {
        self.market_streaming
    }

    /// Returns the stock instrument profile budget.
    #[must_use]
    pub const fn instruments(self) -> RateLimit {
        self.instruments
    }

    /// Returns the account discovery budget.
    #[must_use]
    pub const fn account_list(self) -> RateLimit {
        self.account_list
    }

    /// Returns the account balance query budget.
    #[must_use]
    pub const fn account_balance(self) -> RateLimit {
        self.account_balance
    }

    /// Returns the account position query budget.
    #[must_use]
    pub const fn account_positions(self) -> RateLimit {
        self.account_positions
    }

    /// Returns the order preview budget.
    #[must_use]
    pub const fn order_preview(self) -> RateLimit {
        self.order_preview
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
            RateLimitKind::MarketStreaming => self.market_streaming,
            RateLimitKind::Instruments => self.instruments,
            RateLimitKind::AccountList => self.account_list,
            RateLimitKind::AccountBalance => self.account_balance,
            RateLimitKind::AccountPositions => self.account_positions,
            RateLimitKind::OrderPreview => self.order_preview,
            RateLimitKind::OrderMutation => self.order_mutation,
            RateLimitKind::OrderQuery => self.order_query,
            RateLimitKind::Auth => self.auth,
        }
    }

    /// Returns the order-mutation capacity left for ordinary requests.
    ///
    /// Every constructor rejects an exit reserve that is not smaller than the
    /// order-mutation request limit, so the result is always positive.
    pub(crate) const fn ordinary_order_mutation_capacity(self) -> usize {
        self.order_mutation.max_requests() - self.exit_reserve
    }
}

/// Why an exit reserve cannot be applied to an order-mutation limit.
#[derive(Clone, Copy)]
enum ExitReserveViolation {
    ExceedsMaximum,
    ExhaustsCapacity,
}

impl ExitReserveViolation {
    const fn into_error(self) -> Error {
        match self {
            Self::ExceedsMaximum => {
                Error::Configuration(ConfigurationError::ExitReserveExceedsMaximum)
            }
            Self::ExhaustsCapacity => {
                Error::Configuration(ConfigurationError::ExitReserveExhaustsCapacity)
            }
        }
    }
}

const fn validate_exit_reserve(
    limit: RateLimit,
    max_exit_reserve: usize,
    reserve: usize,
) -> Result<(), ExitReserveViolation> {
    if reserve > max_exit_reserve {
        Err(ExitReserveViolation::ExceedsMaximum)
    } else if reserve >= limit.max_requests() {
        Err(ExitReserveViolation::ExhaustsCapacity)
    } else {
        Ok(())
    }
}

/// Why an admission attempt was refused.
///
/// Direct `try_acquire`/`try_acquire_exit` probes are evaluated at the
/// admission instant. A successful `RatePermit::commit` re-anchors the window
/// entry at commit time, so a refusal from commit (for example `QueueBusy` or
/// `WindowFull` while revalidating a stale permit) evaluates the window at
/// commit time.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum RateLimitReason {
    /// The rolling window has no capacity left for this admission class,
    /// including when a stale permit cannot be re-admitted at commit time.
    WindowFull,
    /// A request of the same admission class is already queued ahead,
    /// including during commit-time revalidation of a stale permit.
    QueueBusy,
    /// A provider-directed cooldown is active for the shared limiter.
    ProviderCooldown,
    /// A newly configured rolling window overlaps retired process history.
    /// Admission waits until all potentially relevant history is available.
    HistoryUnavailable,
    /// The admission deadline elapsed: while the request was queued before
    /// admission, or after admission but before a permit was committed. The
    /// refusal never authorizes an outbound attempt and consumes no capacity.
    DeadlineElapsed,
}

impl fmt::Display for RateLimitReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::WindowFull => "rolling window full",
            Self::QueueBusy => "same-class admission queue busy",
            Self::ProviderCooldown => "provider cooldown active",
            Self::HistoryUnavailable => "rolling-window history unavailable",
            Self::DeadlineElapsed => "admission deadline elapsed",
        })
    }
}

/// Refusal returned when an admission attempt is not granted.
///
/// A refusal prevents an outbound attempt, but it does not by itself say
/// whether local request preparation or signing already happened: refusals
/// from admission happen before that work, while a permit refused at commit
/// may come after it. The caller must not send on any refusal.
///
/// `retry_after` is the delay until the provider cooldown, available history and
/// rolling window would permit the same admission class, assuming cooldowns, the reserve, and
/// accepted admissions do not change in the meantime. It is
/// [`Duration::ZERO`] when there is neither an active cooldown nor a capacity
/// delay, but a queued same-class request or elapsed deadline caused refusal.
/// It is advisory and
/// reserves neither capacity nor a queue position.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
#[error("{kind} admission refused: {reason}; retry after {retry_after:?}")]
pub struct RateLimitExceeded {
    /// Category whose rolling window or admission queue applies.
    pub kind: RateLimitKind,
    /// Delay until the provider cooldown, available history and rolling window allow admission.
    pub retry_after: Duration,
    /// Why the admission attempt was refused.
    pub reason: RateLimitReason,
}
