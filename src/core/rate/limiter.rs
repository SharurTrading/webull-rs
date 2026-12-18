// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Thread-safe rolling-window admission shared by clients and threads.

use std::{collections::VecDeque, sync::Arc};

use parking_lot::Mutex;
use tokio::{sync::Notify, time::Instant};

use super::{MAX_EXIT_RESERVE, RateLimitConfig, RateLimitExceeded, RateLimitKind};
use crate::core::error::{ConfigurationError, Error};

const MAX_INITIAL_CAPACITY: usize = 1_024;

/// Shared rolling-window rate limiter for all Webull request categories.
///
/// Clones share the same counters, so requests across client clones and
/// threads count against one set of provider budgets. Admission is atomic:
/// exactly `max_requests` attempts fit within each rolling window, and every
/// later attempt is refused with the earliest retry delay.
#[derive(Clone)]
pub struct RateLimiter {
    state: Arc<State>,
}

struct State {
    config: RateLimitConfig,
    inner: Mutex<Inner>,
    changed: Notify,
}

struct Inner {
    exit_reserve: usize,
    windows: Windows,
}

#[derive(Debug)]
struct Windows {
    market_data: VecDeque<Instant>,
    order_mutation: VecDeque<Instant>,
    order_query: VecDeque<Instant>,
    auth: VecDeque<Instant>,
}

impl Windows {
    fn new(config: RateLimitConfig) -> Self {
        Self {
            market_data: VecDeque::with_capacity(window_capacity(config.market_data())),
            order_mutation: VecDeque::with_capacity(window_capacity(config.order_mutation())),
            order_query: VecDeque::with_capacity(window_capacity(config.order_query())),
            auth: VecDeque::with_capacity(window_capacity(config.auth())),
        }
    }

    fn for_kind(&mut self, kind: RateLimitKind) -> &mut VecDeque<Instant> {
        match kind {
            RateLimitKind::MarketData => &mut self.market_data,
            RateLimitKind::OrderMutation => &mut self.order_mutation,
            RateLimitKind::OrderQuery => &mut self.order_query,
            RateLimitKind::Auth => &mut self.auth,
        }
    }
}

fn window_capacity(limit: super::RateLimit) -> usize {
    limit.max_requests().min(MAX_INITIAL_CAPACITY)
}

impl RateLimiter {
    /// Creates a limiter using the supplied category budgets.
    #[must_use]
    pub fn new(config: RateLimitConfig) -> Self {
        let exit_reserve = config.exit_reserve();
        Self {
            state: Arc::new(State {
                config,
                inner: Mutex::new(Inner {
                    exit_reserve,
                    windows: Windows::new(config),
                }),
                changed: Notify::new(),
            }),
        }
    }

    /// Returns the configured category budgets, including the live exit reserve.
    #[must_use]
    pub fn config(&self) -> RateLimitConfig {
        let exit_reserve = self.state.inner.lock().exit_reserve;
        self.state.config.with_current_exit_reserve(exit_reserve)
    }

    /// Replaces the order-mutation exit reserve at runtime.
    ///
    /// Zero releases the reserve. Changes apply to every clone sharing this
    /// limiter, preserve accepted admissions, and wake ordinary waiters so
    /// they recheck capacity.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when `reserve` exceeds
    /// [`MAX_EXIT_RESERVE`] or is not smaller than the order-mutation request
    /// limit. Invalid changes leave the current reserve unchanged.
    pub fn set_exit_reserve(&self, reserve: usize) -> Result<(), Error> {
        let order_mutation_limit = self.state.config.order_mutation().max_requests();
        if reserve > MAX_EXIT_RESERVE {
            return Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum,
            ));
        }
        if reserve >= order_mutation_limit {
            return Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity,
            ));
        }
        let changed = {
            let mut inner = self.state.inner.lock();
            let changed = inner.exit_reserve != reserve;
            inner.exit_reserve = reserve;
            changed
        };
        if changed {
            self.state.changed.notify_waiters();
        }
        Ok(())
    }

    /// Attempts to admit one ordinary request without waiting.
    ///
    /// Ordinary order-mutation requests stop below the configured exit
    /// reserve. Refused attempts do not consume capacity and do not extend
    /// the window.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimitExceeded`] when the category's rolling window is full.
    pub fn try_acquire(&self, kind: RateLimitKind) -> Result<(), RateLimitExceeded> {
        self.try_acquire_inner(kind, false)
    }

    /// Attempts to admit one order-mutation request eligible for reserved exit capacity.
    ///
    /// Exit requests share the aggregate order-mutation window and may use
    /// the full limit, including capacity protected from ordinary requests.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimitExceeded`] when the aggregate order-mutation window
    /// is full.
    pub fn try_acquire_exit(&self) -> Result<(), RateLimitExceeded> {
        self.try_acquire_inner(RateLimitKind::OrderMutation, true)
    }

    fn try_acquire_inner(
        &self,
        kind: RateLimitKind,
        is_exit: bool,
    ) -> Result<(), RateLimitExceeded> {
        let limit = self.state.config.limit(kind);
        let now = Instant::now();
        let mut inner = self.state.inner.lock();
        let capacity = if kind == RateLimitKind::OrderMutation && !is_exit {
            limit.max_requests().saturating_sub(inner.exit_reserve)
        } else {
            limit.max_requests()
        };
        let admitted = inner.windows.for_kind(kind);
        while admitted
            .front()
            .is_some_and(|oldest| now.saturating_duration_since(*oldest) >= limit.window())
        {
            admitted.pop_front();
        }
        if admitted.len() < capacity {
            admitted.push_back(now);
            Ok(())
        } else {
            let index = admitted.len().saturating_sub(capacity);
            let retry_after = admitted.get(index).map_or(limit.window(), |entry| {
                limit
                    .window()
                    .saturating_sub(now.saturating_duration_since(*entry))
            });
            Err(RateLimitExceeded { kind, retry_after })
        }
    }

    /// Waits asynchronously until one ordinary request in `kind` may be admitted.
    ///
    /// Dropping the future before admission leaves no reservation behind.
    pub async fn acquire(&self, kind: RateLimitKind) {
        loop {
            let notified = self.state.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match self.try_acquire(kind) {
                Ok(()) => return,
                Err(exceeded) => {
                    tokio::select! {
                        () = &mut notified => {}
                        () = tokio::time::sleep(exceeded.retry_after) => {}
                    }
                }
            }
        }
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(RateLimitConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Barrier, thread, time::Duration};

    use super::*;
    use crate::core::rate::RateLimit;

    const DOCUMENTED_KINDS: [RateLimitKind; 4] = [
        RateLimitKind::MarketData,
        RateLimitKind::OrderMutation,
        RateLimitKind::OrderQuery,
        RateLimitKind::Auth,
    ];

    fn single_limit_config(limit: RateLimit) -> RateLimitConfig {
        RateLimitConfig::new(limit, limit, limit, limit)
    }

    fn reserved_limiter(limit_requests: usize, reserve: usize) -> RateLimiter {
        let limit = RateLimit::new(limit_requests, Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let config = RateLimitConfig::default()
            .with_order_mutation(limit)
            .with_exit_reserve(reserve)
            .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
        RateLimiter::new(config)
    }

    #[test]
    fn documented_default_limits_match_the_webull_skill_table() {
        let config = RateLimitConfig::default();
        assert_eq!(
            config.market_data(),
            RateLimit::new(300, Duration::from_secs(60))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
        );
        assert_eq!(
            config.order_mutation(),
            RateLimit::new(600, Duration::from_secs(60))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
        );
        assert_eq!(
            config.order_query(),
            RateLimit::new(2, Duration::from_secs(2))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
        );
        assert_eq!(
            config.auth(),
            RateLimit::new(10, Duration::from_secs(30))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
        );
    }

    #[test]
    fn rate_limit_rejects_zero_requests_or_zero_window() {
        assert!(RateLimit::new(0, Duration::from_secs(1)).is_err());
        assert!(RateLimit::new(1, Duration::ZERO).is_err());
    }

    #[test]
    fn allows_full_documented_limit_for_each_bucket_before_refusing() {
        for kind in DOCUMENTED_KINDS {
            let limiter = RateLimiter::default();
            let limit = limiter.config().limit(kind);
            for request_number in 1..=limit.max_requests() {
                assert!(
                    limiter.try_acquire(kind).is_ok(),
                    "{kind} request {request_number} must fit the documented limit"
                );
            }
            let refused = limiter
                .try_acquire(kind)
                .err()
                .unwrap_or_else(|| panic!("{kind} over-limit request must be refused"));
            assert_eq!(refused.kind, kind);
            assert!(refused.retry_after > Duration::ZERO);
            assert!(refused.retry_after <= limit.window());
        }
    }

    #[test]
    fn buckets_are_independent_across_categories() {
        let limiter = RateLimiter::default();
        for _ in 0..limiter.config().order_query().max_requests() {
            assert!(limiter.try_acquire(RateLimitKind::OrderQuery).is_ok());
        }
        assert!(limiter.try_acquire(RateLimitKind::OrderQuery).is_err());
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::MarketData).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
    }

    #[test]
    fn shared_limiter_enforces_exact_limit_across_threads() {
        const THREADS: usize = 8;
        const ATTEMPTS_PER_THREAD: usize = 20;
        let limiter = RateLimiter::default();
        let expected = limiter.config().auth().max_requests();
        let barrier = Barrier::new(THREADS);
        let admitted = thread::scope(|scope| {
            let handles: Vec<_> = (0..THREADS)
                .map(|_| {
                    let limiter = limiter.clone();
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        let mut admitted = 0_usize;
                        for _ in 0..ATTEMPTS_PER_THREAD {
                            match limiter.try_acquire(RateLimitKind::Auth) {
                                Ok(()) => admitted += 1,
                                Err(refused) => {
                                    assert_eq!(refused.kind, RateLimitKind::Auth);
                                    assert!(refused.retry_after > Duration::ZERO);
                                }
                            }
                        }
                        admitted
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| panic!("worker thread must not panic"))
                })
                .sum::<usize>()
        });
        assert_eq!(admitted, expected);
        assert!(
            expected < THREADS * ATTEMPTS_PER_THREAD,
            "the concurrent attempt count must exceed the documented limit"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn over_limit_attempts_are_refused_without_extending_the_window() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(2, Duration::from_secs(2))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        for _ in 0..5 {
            let refused = limiter
                .try_acquire(RateLimitKind::Auth)
                .err()
                .unwrap_or_else(|| panic!("over-limit request must be refused"));
            assert_eq!(refused.kind, RateLimitKind::Auth);
            assert!(refused.retry_after <= Duration::from_secs(2));
        }

        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_ok(),
            "refused attempts must not have extended the rolling window"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn rolling_window_releases_capacity_after_its_duration() {
        let window = Duration::from_secs(2);
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(2, window)
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        let refused = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("full window must refuse"));
        assert_eq!(refused.retry_after, window);

        tokio::time::advance(Duration::from_secs(1)).await;
        let refused = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("half-open window must refuse"));
        assert_eq!(refused.retry_after, Duration::from_secs(1));

        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn async_acquire_waits_until_capacity_is_released() {
        let window = Duration::from_secs(10);
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, window)
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        limiter.acquire(RateLimitKind::Auth).await;

        let waiter_limiter = limiter.clone();
        let waiter = tokio::spawn(async move {
            waiter_limiter.acquire(RateLimitKind::Auth).await;
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());

        tokio::time::advance(window).await;
        waiter
            .await
            .unwrap_or_else(|error| panic!("waiting task must finish: {error}"));
    }

    #[test]
    fn exit_reserve_defaults_to_zero_and_is_capped_at_fifty() {
        let config = RateLimitConfig::default();
        assert_eq!(config.exit_reserve(), 0);
        assert_eq!(
            config
                .with_exit_reserve(MAX_EXIT_RESERVE)
                .unwrap_or_else(|error| panic!("maximum reserve must be valid: {error}"))
                .exit_reserve(),
            MAX_EXIT_RESERVE
        );
        assert!(matches!(
            config.with_exit_reserve(MAX_EXIT_RESERVE + 1),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum
            ))
        ));

        let small_limit = RateLimit::new(5, Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let small = config.with_order_mutation(small_limit);
        assert!(matches!(
            small.with_exit_reserve(5),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity
            ))
        ));
        assert_eq!(
            small
                .with_exit_reserve(4)
                .unwrap_or_else(|error| panic!("reserve below limit must be valid: {error}"))
                .exit_reserve(),
            4
        );
    }

    #[tokio::test(start_paused = true)]
    async fn exit_reserve_keeps_ordinary_requests_below_reserved_capacity() {
        let limiter = reserved_limiter(5, 2);
        for request_number in 1..=3 {
            assert!(
                limiter.try_acquire(RateLimitKind::OrderMutation).is_ok(),
                "ordinary request {request_number} must fit below the reserve"
            );
        }
        let refused = limiter
            .try_acquire(RateLimitKind::OrderMutation)
            .err()
            .unwrap_or_else(|| panic!("ordinary request must stop at the reserve"));
        assert_eq!(refused.kind, RateLimitKind::OrderMutation);
        assert_eq!(refused.retry_after, Duration::from_secs(10));

        assert!(limiter.try_acquire_exit().is_ok());
        assert!(limiter.try_acquire_exit().is_ok());
        let refused = limiter
            .try_acquire_exit()
            .err()
            .unwrap_or_else(|| panic!("exit requests must not exceed the aggregate limit"));
        assert_eq!(refused.kind, RateLimitKind::OrderMutation);
        assert_eq!(refused.retry_after, Duration::from_secs(10));
        assert!(limiter.try_acquire_exit().is_err());

        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        assert!(limiter.try_acquire_exit().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn reserved_retry_after_waits_for_enough_aggregate_entries_to_expire() {
        let limiter = reserved_limiter(5, 2);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert!(limiter.try_acquire_exit().is_ok());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(limiter.try_acquire_exit().is_ok());
        let exit_refusal = limiter
            .try_acquire_exit()
            .err()
            .unwrap_or_else(|| panic!("full aggregate window must refuse exits"));
        let ordinary_refusal = limiter
            .try_acquire(RateLimitKind::OrderMutation)
            .err()
            .unwrap_or_else(|| panic!("full aggregate window must refuse ordinary requests"));
        assert_eq!(exit_refusal.retry_after, Duration::from_secs(6));
        assert_eq!(ordinary_refusal.retry_after, Duration::from_secs(8));

        tokio::time::advance(Duration::from_secs(6)).await;
        let ordinary_refusal = limiter
            .try_acquire(RateLimitKind::OrderMutation)
            .err()
            .unwrap_or_else(|| panic!("ordinary request must still wait for aggregate capacity"));
        assert_eq!(ordinary_refusal.retry_after, Duration::from_secs(2));

        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
    }

    #[test]
    fn concurrent_exit_requests_share_the_reserved_capacity_across_threads() {
        const THREADS: usize = 20;
        let limiter = reserved_limiter(5, 2);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        let barrier = Barrier::new(THREADS);
        let admitted = thread::scope(|scope| {
            let handles: Vec<_> = (0..THREADS)
                .map(|_| {
                    let limiter = limiter.clone();
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        limiter.try_acquire_exit().is_ok()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| panic!("worker thread must not panic"))
                })
                .filter(|admitted| *admitted)
                .count()
        });
        assert_eq!(admitted, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_waiter_stays_blocked_when_exits_consume_the_reserve() {
        let limiter = reserved_limiter(5, 2);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        let waiter_limiter = limiter.clone();
        let waiter = tokio::spawn(async move {
            waiter_limiter.acquire(RateLimitKind::OrderMutation).await;
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());

        assert!(limiter.try_acquire_exit().is_ok());
        assert!(limiter.try_acquire_exit().is_ok());
        tokio::task::yield_now().await;
        assert!(
            !waiter.is_finished(),
            "exit admissions must not release the aggregate limit to ordinary waiters"
        );
        assert!(limiter.try_acquire_exit().is_err());

        tokio::time::advance(Duration::from_secs(10)).await;
        waiter
            .await
            .unwrap_or_else(|error| panic!("waiting task must finish: {error}"));
    }

    #[tokio::test(start_paused = true)]
    async fn releasing_the_reserve_wakes_all_ordinary_waiters_without_advancing_time() {
        let limiter = reserved_limiter(5, 2);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }

        let first = limiter.acquire(RateLimitKind::OrderMutation);
        let second = limiter.acquire(RateLimitKind::OrderMutation);
        tokio::pin!(first, second);
        assert!(futures_util::poll!(first.as_mut()).is_pending());
        assert!(futures_util::poll!(second.as_mut()).is_pending());

        let started = tokio::time::Instant::now();
        limiter
            .set_exit_reserve(0)
            .unwrap_or_else(|error| panic!("releasing the reserve must succeed: {error}"));
        assert!(futures_util::poll!(first.as_mut()).is_ready());
        assert!(futures_util::poll!(second.as_mut()).is_ready());
        assert_eq!(tokio::time::Instant::now(), started);
    }

    #[tokio::test(start_paused = true)]
    async fn exit_reserve_cap_of_fifty_limits_ordinary_requests_but_not_exits() {
        let limit = RateLimit::new(60, Duration::from_secs(60))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let config = RateLimitConfig::default()
            .with_order_mutation(limit)
            .with_exit_reserve(MAX_EXIT_RESERVE)
            .unwrap_or_else(|error| panic!("maximum reserve must be valid: {error}"));
        let limiter = RateLimiter::new(config);
        for _ in 0..10 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_err());
        for _ in 0..MAX_EXIT_RESERVE {
            assert!(limiter.try_acquire_exit().is_ok());
        }
        assert!(limiter.try_acquire_exit().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn exit_reserve_only_applies_to_order_mutation_bucket() {
        let limiter = reserved_limiter(5, 4);
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_err());
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::MarketData).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::OrderQuery).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn runtime_reserve_changes_preserve_admissions_and_retry_timing() {
        let limiter = reserved_limiter(5, 2);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        tokio::time::advance(Duration::from_secs(3)).await;
        limiter
            .set_exit_reserve(0)
            .unwrap_or_else(|error| panic!("releasing the reserve must succeed: {error}"));
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        let refused = limiter
            .try_acquire(RateLimitKind::OrderMutation)
            .err()
            .unwrap_or_else(|| panic!("full aggregate window must refuse"));
        assert_eq!(refused.retry_after, Duration::from_secs(7));

        limiter
            .set_exit_reserve(4)
            .unwrap_or_else(|error| panic!("increasing the reserve must succeed: {error}"));
        let refused = limiter
            .try_acquire(RateLimitKind::OrderMutation)
            .err()
            .unwrap_or_else(|| panic!("raised reserve must refuse ordinary requests"));
        assert_eq!(refused.retry_after, Duration::from_secs(10));
        let exit_refused = limiter
            .try_acquire_exit()
            .err()
            .unwrap_or_else(|| panic!("full aggregate window must refuse exits"));
        assert_eq!(exit_refused.retry_after, Duration::from_secs(7));
    }

    #[tokio::test(start_paused = true)]
    async fn runtime_reserve_changes_wake_ordinary_waiters_and_reject_invalid_values() {
        let limiter = reserved_limiter(5, 2);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        let waiter_limiter = limiter.clone();
        let waiter = tokio::spawn(async move {
            waiter_limiter.acquire(RateLimitKind::OrderMutation).await;
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());

        limiter
            .set_exit_reserve(0)
            .unwrap_or_else(|error| panic!("releasing the reserve must succeed: {error}"));
        tokio::task::yield_now().await;
        assert!(waiter.is_finished());
        waiter
            .await
            .unwrap_or_else(|error| panic!("waiting task must finish: {error}"));
        assert_eq!(limiter.config().exit_reserve(), 0);

        assert!(matches!(
            limiter.set_exit_reserve(MAX_EXIT_RESERVE + 1),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum
            ))
        ));
        assert!(matches!(
            limiter.set_exit_reserve(5),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity
            ))
        ));
        assert_eq!(limiter.config().exit_reserve(), 0);
        limiter
            .set_exit_reserve(4)
            .unwrap_or_else(|error| panic!("increasing the reserve must succeed: {error}"));
        assert_eq!(limiter.config().exit_reserve(), 4);
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_err());
        assert!(limiter.try_acquire_exit().is_ok());
    }
}
