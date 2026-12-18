// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Thread-safe rolling-window admission shared by clients and threads.

use std::{collections::VecDeque, sync::Arc};

use parking_lot::Mutex;
use tokio::{sync::Notify, time::Instant};

use super::{RateLimit, RateLimitConfig, RateLimitExceeded, RateLimitKind};
use crate::core::error::Error;

const MAX_INITIAL_CAPACITY: usize = 1_024;

/// Shared rolling-window rate limiter for all Webull request categories.
///
/// Clones share the same counters, so requests across client clones and
/// threads count against one set of provider budgets. Admission is atomic:
/// up to `max_requests` aggregate attempts fit within each rolling window, and
/// every later attempt is refused with the earliest retry delay. Ordinary
/// order-mutation requests stop below the configured exit reserve, while
/// [`Self::try_acquire_exit`] may use the full order-mutation limit.
#[derive(Clone)]
pub struct RateLimiter {
    state: Arc<State>,
}

struct State {
    inner: Mutex<Inner>,
    changed: Notify,
}

struct Inner {
    config: RateLimitConfig,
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

fn window_capacity(limit: RateLimit) -> usize {
    limit.max_requests().min(MAX_INITIAL_CAPACITY)
}

/// Selects whether an admission may use the reserve-protected capacity.
#[derive(Clone, Copy)]
enum Admission {
    Ordinary(RateLimitKind),
    Exit,
}

impl RateLimiter {
    /// Creates a limiter using the supplied category budgets.
    ///
    /// The configuration's constructors guarantee that the exit reserve is
    /// smaller than the order-mutation request limit, so ordinary
    /// order-mutation capacity is always positive.
    #[must_use]
    pub fn new(config: RateLimitConfig) -> Self {
        let windows = Windows::new(config);
        Self {
            state: Arc::new(State {
                inner: Mutex::new(Inner { config, windows }),
                changed: Notify::new(),
            }),
        }
    }

    /// Returns the configured category budgets, including the live exit reserve.
    #[must_use]
    pub fn config(&self) -> RateLimitConfig {
        self.state.inner.lock().config
    }

    /// Replaces the order-mutation exit reserve at runtime.
    ///
    /// Zero releases the reserve. Changes apply to every clone sharing this
    /// limiter, preserve accepted admissions, and wake waiters so they recheck
    /// capacity. The same validation rules as
    /// [`RateLimitConfig::with_exit_reserve`] apply.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when `reserve` exceeds the maximum
    /// exit reserve or is not smaller than the order-mutation request limit.
    /// Invalid changes leave the current reserve unchanged.
    pub fn set_exit_reserve(&self, reserve: usize) -> Result<(), Error> {
        let changed = {
            let mut inner = self.state.inner.lock();
            let next = inner.config.with_exit_reserve(reserve)?;
            let changed = next != inner.config;
            inner.config = next;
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
        self.try_acquire_inner(Admission::Ordinary(kind))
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
        self.try_acquire_inner(Admission::Exit)
    }

    fn try_acquire_inner(&self, admission: Admission) -> Result<(), RateLimitExceeded> {
        let mut inner = self.state.inner.lock();
        // Sample the clock while holding the admission lock: a timestamp taken
        // before a contended lock would record the admission earlier than it
        // happened and could expire it before a real rolling window elapses.
        let now = Instant::now();
        let (kind, limit, capacity) = match admission {
            Admission::Ordinary(kind) => {
                let limit = inner.config.limit(kind);
                let capacity = if kind == RateLimitKind::OrderMutation {
                    inner.config.ordinary_order_mutation_capacity()
                } else {
                    limit.max_requests()
                };
                (kind, limit, capacity)
            }
            Admission::Exit => {
                let limit = inner.config.order_mutation();
                (RateLimitKind::OrderMutation, limit, limit.max_requests())
            }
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
            let index = admitted.len() - capacity;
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
    /// # Cancel safety
    ///
    /// Dropping the future before admission leaves no reservation behind:
    /// capacity is consumed only when an admission succeeds.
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
    use std::{
        sync::{Barrier, mpsc},
        thread,
        time::Duration,
    };

    use super::*;
    use crate::core::{
        error::ConfigurationError,
        rate::{MAX_EXIT_RESERVE, RateLimit},
    };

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
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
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
        assert!(RateLimit::new(1, Duration::MAX).is_err());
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

    #[test]
    fn admission_timestamp_is_sampled_after_waiting_for_the_limiter_lock() {
        let window = Duration::from_millis(200);
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, window)
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let lock_holder = limiter.state.inner.lock();
        let (started_tx, started_rx) = mpsc::channel();
        let worker = {
            let limiter = limiter.clone();
            thread::spawn(move || {
                started_tx
                    .send(())
                    .unwrap_or_else(|_| panic!("test coordination channel must stay open"));
                limiter.try_acquire(RateLimitKind::Auth)
            })
        };
        started_rx
            .recv()
            .unwrap_or_else(|_| panic!("worker must report that it started"));
        thread::sleep(window + Duration::from_millis(50));
        drop(lock_holder);

        worker
            .join()
            .unwrap_or_else(|_| panic!("worker thread must not panic"))
            .unwrap_or_else(|error| panic!("blocked attempt must be admitted: {error}"));
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_err(),
            "an admission must not be timestamped before it acquired the lock"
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
        let small = config
            .with_order_mutation(small_limit)
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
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

    #[test]
    fn reducing_the_order_mutation_limit_below_the_reserve_is_rejected() {
        let reserved = RateLimitConfig::default()
            .with_exit_reserve(MAX_EXIT_RESERVE)
            .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
        let too_small = RateLimit::new(MAX_EXIT_RESERVE, Duration::from_secs(60))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        assert!(matches!(
            reserved.with_order_mutation(too_small),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity
            ))
        ));
        assert_eq!(reserved.exit_reserve(), MAX_EXIT_RESERVE);
        assert_eq!(reserved.order_mutation().max_requests(), 600);

        let one_ordinary_slot = RateLimit::new(MAX_EXIT_RESERVE + 1, Duration::from_secs(60))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let adjusted = reserved
            .with_order_mutation(one_ordinary_slot)
            .unwrap_or_else(|error| panic!("reserve below the new limit must be valid: {error}"));
        assert_eq!(adjusted.exit_reserve(), MAX_EXIT_RESERVE);
        assert_eq!(adjusted.ordinary_order_mutation_capacity(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn builder_sequence_cannot_drop_ordinary_capacity_to_zero() {
        let reserved = RateLimitConfig::default()
            .with_exit_reserve(MAX_EXIT_RESERVE)
            .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
        let tiny = RateLimit::new(5, Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        assert!(matches!(
            reserved.with_order_mutation(tiny),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity
            ))
        ));

        let limit = RateLimit::new(5, Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let config = RateLimitConfig::default()
            .with_exit_reserve(2)
            .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"))
            .with_order_mutation(limit)
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        assert_eq!(config.ordinary_order_mutation_capacity(), 3);
        let limiter = RateLimiter::new(config);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_err());
        for _ in 0..2 {
            assert!(limiter.try_acquire_exit().is_ok());
        }
        assert!(limiter.try_acquire_exit().is_err());
    }

    #[test]
    fn configuration_and_runtime_exit_reserve_validation_agree() {
        for limit_requests in [1, 5, 50, 51, 600] {
            for reserve in [0, 1, 4, 50, 51] {
                let limit = RateLimit::new(limit_requests, Duration::from_secs(60))
                    .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
                let base = RateLimitConfig::default()
                    .with_order_mutation(limit)
                    .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
                let config_result = base.with_exit_reserve(reserve);
                let limiter = RateLimiter::new(base);
                let runtime_result = limiter.set_exit_reserve(reserve);
                match (config_result, runtime_result) {
                    (Ok(config), Ok(())) => {
                        assert_eq!(config.exit_reserve(), reserve);
                        assert_eq!(limiter.config().exit_reserve(), reserve);
                    }
                    (Err(config_error), Err(runtime_error)) => {
                        assert_eq!(
                            config_error.to_string(),
                            runtime_error.to_string(),
                            "limit {limit_requests}, reserve {reserve}"
                        );
                        assert_eq!(
                            limiter.config().exit_reserve(),
                            0,
                            "a rejected runtime reserve must not change the limiter"
                        );
                    }
                    _ => panic!(
                        "configuration and runtime validation disagree for limit {limit_requests}, reserve {reserve}"
                    ),
                }
            }
        }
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
    async fn dropping_a_waiting_acquire_leaves_no_reservation_behind() {
        let limiter = reserved_limiter(5, 2);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        {
            let waiting = limiter.acquire(RateLimitKind::OrderMutation);
            tokio::pin!(waiting);
            assert!(futures_util::poll!(waiting.as_mut()).is_pending());
        }

        limiter
            .set_exit_reserve(0)
            .unwrap_or_else(|error| panic!("releasing the reserve must succeed: {error}"));
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_err());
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
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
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
