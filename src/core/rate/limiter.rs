// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Thread-safe rolling-window admission shared by clients and threads.

use std::{collections::VecDeque, fmt, sync::Arc, time::Duration};

use parking_lot::Mutex;
use tokio::{sync::Notify, time::Instant};

use super::{RateLimit, RateLimitConfig, RateLimitExceeded, RateLimitKind, RateLimitReason};
use crate::core::error::Error;

const MAX_INITIAL_CAPACITY: usize = 1_024;

/// Shared rolling-window rate limiter for all Webull request categories.
///
/// Budgets come from the [`RateLimitConfig`] passed to [`RateLimiter::new`];
/// use [`RateLimitConfig::for_region`] for a built-in region/environment
/// deployment, or [`RateLimitConfig::default`] (the US production defaults) for
/// a custom or unknown endpoint. [`RateLimiter::default`] uses those defaults.
///
/// Clones share the admission history, policy and provider cooldown, so
/// requests across client clones and threads count against one set of budgets.
/// Independently built clients targeting one normalized REST origin share
/// process-wide admission history and cooldown. Loopback fixture clients have
/// private pools, and an explicitly supplied limiter selects its own pool.
/// Policies may differ by
/// region or explicit configuration. Admission is atomic:
/// up to `max_requests` aggregate attempts fit within each rolling window, and
/// every later attempt is refused with the earliest retry delay. Ordinary
/// order-mutation requests stop below the configured exit reserve, while the
/// exit admission methods may use the full order-mutation limit.
///
/// # Fairness and priority
///
/// Async admission is first-in-first-out within each admission class: ordinary
/// requests for one category queue together, and exit-class order mutations
/// queue together. [`Self::try_acquire`] and [`Self::try_acquire_exit`] are
/// non-waiting probes and, in the absence of a provider cooldown, refuse with
/// `RateLimitReason::QueueBusy` while a waiter of the same class is queued, so
/// a direct attempt cannot overtake queued work. Exit waiters are not blocked
/// by ordinary waiters and may use
/// reserve-protected capacity; ordinary waiters remain bounded by the ordinary
/// capacity (`max_requests - exit_reserve`). The maximum reserve is configured
/// on [`RateLimitConfig`] (default `DEFAULT_MAX_EXIT_RESERVE`, 50) and travels
/// with the limiter; [`Self::set_exit_reserve`] enforces that configured
/// maximum.
///
/// # Permits, refunds, and deadlines
///
/// [`Self::acquire_until`] and [`Self::acquire_exit_until`] return a
/// `RatePermit` carrying the window entry. An uncommitted permit refunds its
/// entry and wakes queued waiters when dropped; `RatePermit::commit` consumes
/// the entry and is required before an outbound attempt. Commit revalidates and
/// re-anchors the entry under the window lock: a current entry is moved to
/// commit time, and an entry that aged out is re-admitted at commit time only
/// when capacity and same-class fairness allow, otherwise refused. A permit
/// whose deadline has elapsed refuses to commit, refunds its entry, and must
/// not be sent. [`Self::acquire`] and [`Self::acquire_exit`] are the no-deadline
/// convenience forms that commit immediately. Direct [`Self::try_acquire`] and
/// [`Self::try_acquire_exit`] probes remain admission-instant and are not
/// re-anchored to a later send. Deadlines are absolute instants on the Tokio
/// monotonic clock (`tokio::time::Instant`), the same clock the limiter uses
/// for rolling-window admission.
///
/// [`Self::apply_cooldown`] extends a provider-directed cooldown for this
/// limiter. The cooldown applies to all categories, including exits. Commit
/// rechecks this authority so an admitted but unsent request cannot bypass it.
/// Newly configured policies whose window overlaps discarded admission history
/// are refused until the missing prefix is outside that window.
///
/// # Runtime
///
/// The async admission methods use the Tokio timer to wait for capacity and
/// deadlines. They require a caller-owned Tokio runtime with the time driver
/// enabled; polling an admission that has to wait without a current timer
/// panics inside `tokio::time::sleep`. The limiter starts no runtime and spawns
/// no tasks.
#[derive(Clone)]
pub struct RateLimiter {
    state: Arc<State>,
    policy: Arc<Mutex<RateLimitConfig>>,
}

struct State {
    inner: Mutex<Inner>,
}

struct Inner {
    windows: Windows,
    waiters: WaitQueues,
    next_id: u64,
    cooldown: Option<Cooldown>,
}

impl Inner {
    fn new(config: RateLimitConfig) -> Self {
        Self {
            windows: Windows::new(config),
            waiters: WaitQueues::new(),
            next_id: 0,
            cooldown: None,
        }
    }

    fn allocate_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    fn cooldown_retry_after(&self, now: Instant) -> Duration {
        self.cooldown
            .map_or(Duration::ZERO, |cooldown| cooldown.remaining_at(now))
    }

    /// Expires entries and returns the delay until both admission constraints allow sending.
    fn capacity_retry_after(
        &mut self,
        config: RateLimitConfig,
        admission: Admission,
        now: Instant,
    ) -> Duration {
        let cooldown = self.cooldown_retry_after(now);
        let (kind, limit, capacity) = admission_parameters(config, admission);
        let window = self.windows.for_kind(kind);
        window.expire(now);
        window
            .retry_after(capacity, limit, now)
            .max(cooldown)
            .max(window.missing_history_delay(limit, now))
    }

    /// Pushes a window entry when capacity allows, or reports a full window.
    fn try_admit(
        &mut self,
        config: RateLimitConfig,
        admission: Admission,
        now: Instant,
    ) -> Result<u64, RateLimitExceeded> {
        let (kind, limit, capacity) = admission_parameters(config, admission);
        let cooldown = self.cooldown_retry_after(now);
        let entry_id = self.allocate_id();
        let window = self.windows.for_kind(kind);
        window.expire(now);
        let window_delay = window.retry_after(capacity, limit, now);
        let missing_history = window.missing_history_delay(limit, now);
        if !cooldown.is_zero() {
            Err(RateLimitExceeded {
                kind,
                retry_after: window_delay.max(cooldown).max(missing_history),
                reason: RateLimitReason::ProviderCooldown,
            })
        } else if !missing_history.is_zero() {
            Err(RateLimitExceeded {
                kind,
                retry_after: window_delay.max(missing_history),
                reason: RateLimitReason::HistoryUnavailable,
            })
        } else if window_delay.is_zero() {
            window.push(now, entry_id);
            Ok(entry_id)
        } else {
            Err(RateLimitExceeded {
                kind,
                retry_after: window_delay,
                reason: RateLimitReason::WindowFull,
            })
        }
    }
}

/// Store duration relative to a monotonic sample so even an exceptionally
/// large provider value cannot overflow an absolute deadline.
#[derive(Clone, Copy)]
struct Cooldown {
    started_at: Instant,
    duration: Duration,
}

impl Cooldown {
    fn remaining_at(self, now: Instant) -> Duration {
        self.duration
            .saturating_sub(now.saturating_duration_since(self.started_at))
    }
}

#[derive(Debug)]
struct Windows {
    buckets: [Window; RateLimitKind::ALL.len()],
}

impl Windows {
    fn new(config: RateLimitConfig) -> Self {
        Self {
            buckets: RateLimitKind::ALL.map(|kind| Window::new(config.limit(kind))),
        }
    }

    fn for_kind(&mut self, kind: RateLimitKind) -> &mut Window {
        &mut self.buckets[kind.index()]
    }

    fn for_admission_mut(&mut self, admission: Admission) -> &mut Window {
        self.for_kind(admission.kind())
    }

    fn retain_policy(&mut self, config: RateLimitConfig) {
        for kind in RateLimitKind::ALL {
            self.for_kind(kind).retain_for(config.limit(kind).window());
        }
    }

    fn retain_all_for(&mut self, duration: Duration) {
        for bucket in &mut self.buckets {
            bucket.retain_for(duration);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    admitted_at: Instant,
    id: u64,
}

#[derive(Debug)]
struct Window {
    entries: VecDeque<Entry>,
    retain_for: Duration,
    last_discarded: Option<Instant>,
}

impl Window {
    fn new(limit: RateLimit) -> Self {
        Self {
            entries: VecDeque::with_capacity(window_capacity(limit)),
            retain_for: limit.window(),
            last_discarded: None,
        }
    }

    fn retain_for(&mut self, duration: Duration) {
        self.retain_for = self.retain_for.max(duration);
    }

    /// Removes entries that have aged out of `window` and reports whether any
    /// were removed.
    fn expire(&mut self, now: Instant) -> bool {
        let mut removed = false;
        while let Some(entry) = self.entries.pop_front_if(|entry| {
            now.saturating_duration_since(entry.admitted_at) >= self.retain_for
        }) {
            self.last_discarded = Some(entry.admitted_at);
            removed = true;
        }
        removed
    }

    fn push(&mut self, admitted_at: Instant, id: u64) {
        self.entries.push_back(Entry { admitted_at, id });
    }

    fn remove(&mut self, id: u64) -> Option<Entry> {
        let position = self.entries.iter().position(|entry| entry.id == id)?;
        self.entries.remove(position)
    }

    /// Newly widened policies cannot know the exact count in a discarded prefix.
    fn missing_history_delay(&self, limit: RateLimit, now: Instant) -> Duration {
        self.last_discarded.map_or(Duration::ZERO, |discarded| {
            limit
                .window()
                .saturating_sub(now.saturating_duration_since(discarded))
        })
    }

    /// Returns the rolling-window delay until `capacity` allows an admission.
    ///
    /// `capacity` is positive for every admission class: the exit reserve is
    /// smaller than the order-mutation limit, and exit capacity is the full
    /// limit. When the window is full, the oldest entry that must expire is the
    /// oldest of the last `capacity` entries. Folding from `now` (an upper
    /// bound on every admission time) finds that entry without an `Option`
    /// fallback or a fabricated retry value.
    fn retry_after(&self, capacity: usize, limit: RateLimit, now: Instant) -> Duration {
        if self.entries.len() < capacity {
            return Duration::ZERO;
        }
        let retry_entry = self
            .entries
            .iter()
            .rev()
            .take(capacity)
            .fold(now, |oldest, entry| oldest.min(entry.admitted_at));
        limit
            .window()
            .saturating_sub(now.saturating_duration_since(retry_entry))
    }
}

fn window_capacity(limit: RateLimit) -> usize {
    limit.max_requests().min(MAX_INITIAL_CAPACITY)
}

/// Selects whether an admission may use the reserve-protected capacity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Admission {
    Ordinary(RateLimitKind),
    Exit,
}

impl Admission {
    const fn kind(self) -> RateLimitKind {
        match self {
            Self::Ordinary(kind) => kind,
            Self::Exit => RateLimitKind::OrderMutation,
        }
    }
}

fn admission_parameters(
    config: RateLimitConfig,
    admission: Admission,
) -> (RateLimitKind, RateLimit, usize) {
    match admission {
        Admission::Ordinary(kind) => {
            let limit = config.limit(kind);
            let capacity = if kind == RateLimitKind::OrderMutation {
                config.ordinary_order_mutation_capacity()
            } else {
                limit.max_requests()
            };
            (kind, limit, capacity)
        }
        Admission::Exit => {
            let limit = config.order_mutation();
            (RateLimitKind::OrderMutation, limit, limit.max_requests())
        }
    }
}

struct Waiter {
    id: u64,
    notify: Arc<Notify>,
}

struct WaitQueues {
    ordinary: [VecDeque<Waiter>; RateLimitKind::ALL.len()],
    exit: VecDeque<Waiter>,
}

impl WaitQueues {
    fn new() -> Self {
        Self {
            ordinary: std::array::from_fn(|_| VecDeque::new()),
            exit: VecDeque::new(),
        }
    }

    fn for_admission_mut(&mut self, admission: Admission) -> &mut VecDeque<Waiter> {
        match admission {
            Admission::Ordinary(kind) => &mut self.ordinary[kind.index()],
            Admission::Exit => &mut self.exit,
        }
    }

    fn for_admission_ref(&self, admission: Admission) -> &VecDeque<Waiter> {
        match admission {
            Admission::Ordinary(kind) => &self.ordinary[kind.index()],
            Admission::Exit => &self.exit,
        }
    }

    fn is_front(&self, admission: Admission, id: u64) -> bool {
        self.for_admission_ref(admission)
            .front()
            .is_some_and(|waiter| waiter.id == id)
    }

    fn is_empty(&self, admission: Admission) -> bool {
        self.for_admission_ref(admission).is_empty()
    }

    fn push(&mut self, admission: Admission, waiter: Waiter) {
        self.for_admission_mut(admission).push_back(waiter);
    }

    /// Removes `id` and returns the notify handle of the new queue head when
    /// the removed waiter was the head.
    fn remove(&mut self, admission: Admission, id: u64) -> Option<Arc<Notify>> {
        let queue = self.for_admission_mut(admission);
        let position = queue.iter().position(|waiter| waiter.id == id)?;
        let was_front = position == 0;
        queue.remove(position)?;
        if was_front {
            queue.front().map(|waiter| Arc::clone(&waiter.notify))
        } else {
            None
        }
    }

    fn front_notifies(&self) -> Vec<Arc<Notify>> {
        let mut heads = Vec::with_capacity(self.ordinary.len() + 1);
        if let Some(waiter) = self.exit.front() {
            heads.push(Arc::clone(&waiter.notify));
        }
        for queue in &self.ordinary {
            if let Some(waiter) = queue.front() {
                heads.push(Arc::clone(&waiter.notify));
            }
        }
        heads
    }
}

fn wake_waiters(waiters: impl IntoIterator<Item = Arc<Notify>>) {
    for waiter in waiters {
        waiter.notify_one();
    }
}

struct WaiterGuard {
    state: Arc<State>,
    admission: Admission,
    id: u64,
    active: bool,
}

impl WaiterGuard {
    fn remove(&mut self, inner: &mut Inner) -> Option<Arc<Notify>> {
        if !self.active {
            return None;
        }
        self.active = false;
        inner.waiters.remove(self.admission, self.id)
    }
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let next = {
            let mut inner = self.state.inner.lock();
            inner.waiters.remove(self.admission, self.id)
        };
        wake_waiters(next);
    }
}

/// A reservation of one rolling-window admission.
///
/// A permit is returned by [`RateLimiter::acquire_until`] and
/// [`RateLimiter::acquire_exit_until`] after the window entry is already
/// reserved. It is not cloneable: exactly one owner decides whether the
/// admission is consumed or refunded.
///
/// # Commit and refund
///
/// Call [`Self::commit`] immediately before the outbound attempt. A successful
/// commit leaves its window entry in place, anchored at commit time, and can no
/// longer be refunded. If the permit is dropped without committing (for example
/// after a local validation, signing, or token failure before any request bytes
/// were sent), its window entry is removed and queued waiters are woken. If the
/// admission deadline has elapsed, [`Self::commit`] returns
/// `RateLimitReason::DeadlineElapsed`, refunds the entry, and the caller must
/// not send. If the window entry aged out while the permit was held,
/// [`Self::commit`] revalidates it at commit time and either re-admits at commit
/// time or refuses with `QueueBusy`/`WindowFull`; see [`Self::commit`].
///
/// # Cancellation
///
/// Dropping an uncommitted permit is safe and acts as a refund. Dropping a
/// committed permit leaves the consumed entry in place.
#[must_use = "dropping an uncommitted RatePermit refunds its admission; commit before sending or drop to refund"]
pub struct RatePermit {
    limiter: RateLimiter,
    admission: Admission,
    entry_id: u64,
    deadline: Option<Instant>,
    committed: bool,
}

impl RatePermit {
    /// Returns the request category this permit admits.
    #[must_use]
    pub fn kind(&self) -> RateLimitKind {
        self.admission.kind()
    }

    /// Returns whether this permit admits an exit-class order mutation.
    #[must_use]
    pub fn is_exit(&self) -> bool {
        matches!(self.admission, Admission::Exit)
    }

    /// Returns the absolute admission deadline, if the permit came from a
    /// deadline-aware acquisition. The deadline is on the Tokio monotonic
    /// clock.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Returns whether the admission deadline has elapsed on the Tokio
    /// monotonic clock.
    ///
    /// [`Self::commit`] performs the authoritative check; this method lets a
    /// caller avoid starting local send preparation for an expired permit.
    /// This checks only the admission deadline, not whether the rolling-window
    /// entry has aged out; [`Self::commit`] revalidates that under the window
    /// lock.
    #[must_use]
    pub fn is_expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Refuse and refund an expired permit before further transport setup.
    /// A current permit is returned unchanged; commit still owns the final
    /// authority, capacity and deadline check immediately before dispatch.
    pub(crate) fn check_deadline(mut self) -> Result<Self, RateLimitExceeded> {
        if !self.is_expired() {
            return Ok(self);
        }
        let (retry_after, heads) = {
            let mut inner = self.limiter.state.inner.lock();
            inner
                .windows
                .for_admission_mut(self.admission)
                .remove(self.entry_id);
            let retry_after =
                inner.capacity_retry_after(self.limiter.config(), self.admission, Instant::now());
            (retry_after, inner.waiters.front_notifies())
        };
        self.committed = true; // The entry has already been refunded under the lock.
        wake_waiters(heads);
        Err(RateLimitExceeded {
            kind: self.kind(),
            retry_after,
            reason: RateLimitReason::DeadlineElapsed,
        })
    }

    /// Marks the admission consumed before the outbound attempt.
    ///
    /// The commitment is revalidated under the same lock that owns the window
    /// entry. The target window is expired first, so an entry that aged out
    /// while the permit was held can never be treated as current. If the
    /// permit's entry is still present and current, it is removed and replaced
    /// by a fresh entry timestamped at commit time, re-anchoring the rolling
    /// window at the commit/send boundary, and `Ok` is returned. If the entry
    /// aged out or was removed:
    ///
    /// - when the admission class has spare capacity and no same-class waiter
    ///   is queued, a fresh entry timestamped at commit time is admitted and
    ///   `Ok` is returned;
    /// - when a same-class waiter is queued, the commit is refused with
    ///   [`RateLimitReason::QueueBusy`] and no capacity is consumed;
    /// - when the admission class has no spare capacity, it is refused with
    ///   [`RateLimitReason::WindowFull`] and no capacity is consumed.
    ///
    /// Every successful commit therefore leaves an entry timestamped at the
    /// commit instant (a re-anchored current entry or a fresh re-admission);
    /// a stale entry is never consumed and no success leaves an older admission
    /// timestamp behind. Direct `try_acquire`/`try_acquire_exit` remain
    /// admission-instant and are not re-anchored. Waiters are woken when the
    /// commit's expiration removes entries or when the permit's entry is found
    /// to be stale.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimitExceeded`] with
    /// [`RateLimitReason::DeadlineElapsed`] when the admission deadline has
    /// elapsed (whether or not the entry is still current), or with
    /// [`RateLimitReason::QueueBusy`] or [`RateLimitReason::WindowFull`] when
    /// a stale entry cannot be re-admitted, or
    /// [`RateLimitReason::ProviderCooldown`] when a provider cooldown is active,
    /// or [`RateLimitReason::HistoryUnavailable`] when the configured window
    /// overlaps retired admission history. On every error the entry is
    /// refunded or is already absent, no capacity is consumed, and the caller
    /// must not send. A `DeadlineElapsed` error may be returned after admission
    /// was granted and after local preparation or signing ran, so it does not
    /// imply that the request was never prepared; it only refuses the send.
    pub fn commit(mut self) -> Result<(), RateLimitExceeded> {
        let (result, heads) = {
            let mut inner = self.limiter.state.inner.lock();
            // Sample the deadline under the same lock that owns the window
            // entry; a stale pre-lock timestamp could consume an expired
            // admission.
            let now = Instant::now();
            let new_entry_id = inner.allocate_id();
            let (kind, limit, capacity) =
                admission_parameters(self.limiter.config(), self.admission);
            let queue_busy = !inner.waiters.is_empty(self.admission);
            let deadline_elapsed = self.deadline.is_some_and(|deadline| now >= deadline);
            let cooldown = inner.cooldown_retry_after(now);
            let (result, needs_wake) = {
                let window = inner.windows.for_kind(kind);
                let expired = window.expire(now);
                // Remove the permit's own entry if it is still current. A
                // successful commit always pushes an entry timestamped at
                // `now`, so the rolling-window budget is anchored at commit
                // (the send boundary), never at an earlier admission time.
                let removed = window.remove(self.entry_id);
                let current = removed.is_some_and(|entry| {
                    now.saturating_duration_since(entry.admitted_at) < limit.window()
                });
                let delay = window.retry_after(capacity, limit, now);
                let missing_history = window.missing_history_delay(limit, now);
                let retry_after = delay.max(cooldown).max(missing_history);
                // Expiring entries, removing the current entry, or finding the
                // permit's entry already gone can free capacity for queued
                // waiters of any class. Re-anchoring a current entry keeps the
                // entry count unchanged, but expiration may still have freed
                // older entries.
                let needs_wake = expired || !current || deadline_elapsed || !cooldown.is_zero();
                let result = if deadline_elapsed {
                    Err(RateLimitExceeded {
                        kind,
                        retry_after,
                        reason: RateLimitReason::DeadlineElapsed,
                    })
                } else if !cooldown.is_zero() {
                    Err(RateLimitExceeded {
                        kind,
                        retry_after,
                        reason: RateLimitReason::ProviderCooldown,
                    })
                } else if !missing_history.is_zero() {
                    Err(RateLimitExceeded {
                        kind,
                        retry_after,
                        reason: RateLimitReason::HistoryUnavailable,
                    })
                } else if current {
                    window.push(now, new_entry_id);
                    Ok(())
                } else if queue_busy {
                    Err(RateLimitExceeded {
                        kind,
                        retry_after,
                        reason: RateLimitReason::QueueBusy,
                    })
                } else if delay.is_zero() {
                    window.push(now, new_entry_id);
                    Ok(())
                } else {
                    Err(RateLimitExceeded {
                        kind,
                        retry_after,
                        reason: RateLimitReason::WindowFull,
                    })
                };
                (result, needs_wake)
            };
            let heads = if needs_wake {
                inner.waiters.front_notifies()
            } else {
                Vec::new()
            };
            (result, heads)
        };
        self.committed = true;
        wake_waiters(heads);
        result
    }
}

impl fmt::Debug for RatePermit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RatePermit")
            .field("kind", &self.kind())
            .field("is_exit", &self.is_exit())
            .field("deadline", &self.deadline)
            .field("committed", &self.committed)
            .finish_non_exhaustive()
    }
}

impl Drop for RatePermit {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut inner = self.limiter.state.inner.lock();
        let removed = inner
            .windows
            .for_admission_mut(self.admission)
            .remove(self.entry_id);
        if removed.is_none() {
            return;
        }
        let heads = inner.waiters.front_notifies();
        drop(inner);
        wake_waiters(heads);
    }
}

enum InfiniteStep {
    Admitted {
        permit: RatePermit,
        next: Option<Arc<Notify>>,
    },
    Wait(Option<Duration>),
}

enum UntilStep {
    Admitted {
        permit: RatePermit,
        next: Option<Arc<Notify>>,
    },
    TimedOut {
        next: Option<Arc<Notify>>,
        retry_after: Duration,
    },
    Wait(Duration),
}

impl RateLimiter {
    /// Creates a limiter using the supplied category budgets.
    ///
    /// The configuration's constructors guarantee that the exit reserve is
    /// smaller than the order-mutation request limit, so ordinary
    /// order-mutation capacity is always positive.
    #[must_use]
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            state: Arc::new(State {
                inner: Mutex::new(Inner::new(config)),
            }),
            policy: Arc::new(Mutex::new(config)),
        }
    }

    pub(super) fn with_policy(&self, config: RateLimitConfig) -> Self {
        self.state.inner.lock().windows.retain_policy(config);
        Self {
            state: Arc::clone(&self.state),
            policy: Arc::new(Mutex::new(config)),
        }
    }

    pub(super) fn retain_history_for(&self, duration: Duration) {
        self.state.inner.lock().windows.retain_all_for(duration);
    }

    /// Returns the configured category budgets, including the live exit reserve
    /// and the configured maximum exit reserve.
    #[must_use]
    pub fn config(&self) -> RateLimitConfig {
        *self.policy.lock()
    }

    /// Installs or extends a provider-directed cooldown shared by every limiter
    /// using this admission pool.
    ///
    /// All categories, including exit requests, respect the cooldown. A
    /// shorter duration cannot shorten an active cooldown. Queued callers
    /// recheck admission; already-granted permits are refused at commit while
    /// the cooldown is active, without consuming their reserved capacity.
    /// The duration is measured on the limiter's monotonic clock from this
    /// call. This holds for large durations without truncating the provider's
    /// evidence. Applying the cooldown starts no task and makes no request.
    pub fn apply_cooldown(&self, duration: Duration) {
        let heads = {
            let mut inner = self.state.inner.lock();
            let now = Instant::now();
            if duration <= inner.cooldown_retry_after(now) {
                return;
            }
            inner.cooldown = Some(Cooldown {
                started_at: now,
                duration,
            });
            inner.waiters.front_notifies()
        };
        wake_waiters(heads);
    }

    /// Replaces the order-mutation exit reserve at runtime.
    ///
    /// Zero releases the reserve. Changes apply to every clone sharing this
    /// limiter, preserve accepted admissions and queue order, and wake queued
    /// waiters so they recheck capacity. The same validation rules as
    /// [`RateLimitConfig::with_exit_reserve`] apply: `reserve` must not exceed
    /// the maximum exit reserve configured on this limiter's
    /// [`RateLimitConfig`] (default `DEFAULT_MAX_EXIT_RESERVE`, 50; configurable
    /// with [`RateLimitConfig::with_max_exit_reserve`]), and must be smaller
    /// than the order-mutation request limit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when `reserve` exceeds the configured
    /// maximum exit reserve or is not smaller than the order-mutation request
    /// limit. Invalid changes leave the current reserve and configured maximum
    /// unchanged.
    pub fn set_exit_reserve(&self, reserve: usize) -> Result<(), Error> {
        let heads = {
            let inner = self.state.inner.lock();
            let mut config = self.policy.lock();
            let next = config.with_exit_reserve(reserve)?;
            let changed = next != *config;
            *config = next;
            if changed {
                inner.waiters.front_notifies()
            } else {
                Vec::new()
            }
        };
        wake_waiters(heads);
        Ok(())
    }

    /// Attempts to admit one ordinary request without waiting.
    ///
    /// Ordinary order-mutation requests stop below the configured exit
    /// reserve. A direct attempt does not overtake a queued waiter of the same
    /// class: while one is queued, this method refuses with
    /// `RateLimitReason::QueueBusy` even if the window has capacity. Refused
    /// attempts do not consume capacity and do not extend the window.
    ///
    /// A successful direct admission is timestamped at the instant the window
    /// lock is acquired in this call and is consumed immediately. It is not
    /// re-anchored to a later send: the budget is anchored at this admission
    /// instant. There is no permit, no later commit, and no refund; use
    /// [`Self::acquire_until`] when local pre-send work may fail or when the
    /// send may happen later.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimitExceeded`] when a provider cooldown is active, the
    /// category's rolling window is full, the window overlaps retired history,
    /// or a waiter of the same class is queued. For
    /// `RateLimitReason::QueueBusy`, `retry_after` is the rolling-window
    /// delay at that moment (possibly zero); it does not estimate queue drain
    /// time and reserves no queue position. Use [`Self::acquire_until`] to
    /// queue fairly with a deadline.
    pub fn try_acquire(&self, kind: RateLimitKind) -> Result<(), RateLimitExceeded> {
        self.try_acquire_direct(Admission::Ordinary(kind))
    }

    /// Attempts to admit one order-mutation request eligible for reserved exit capacity.
    ///
    /// Exit requests share the aggregate order-mutation window and may use
    /// the full limit, including capacity protected from ordinary requests.
    /// A direct exit attempt does not overtake a queued exit waiter; while one
    /// is queued, this method refuses with `RateLimitReason::QueueBusy` even
    /// if the window has capacity. A successful direct admission is timestamped
    /// at the instant the window lock is acquired in this call and is consumed
    /// immediately. It is not re-anchored to a later send: the budget is
    /// anchored at this admission instant. There is no permit, no later commit,
    /// and no refund; use [`Self::acquire_exit_until`] when local pre-send work
    /// may fail or when the send may happen later.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimitExceeded`] when a provider cooldown is active, the
    /// aggregate order-mutation window is full, the window overlaps retired
    /// history or an exit waiter is queued. For
    /// `RateLimitReason::QueueBusy`, `retry_after` is the rolling-window
    /// delay at that moment (possibly zero); it does not estimate queue drain
    /// time and reserves no queue position. Use [`Self::acquire_exit_until`]
    /// to queue fairly with a deadline.
    pub fn try_acquire_exit(&self) -> Result<(), RateLimitExceeded> {
        self.try_acquire_direct(Admission::Exit)
    }

    fn try_acquire_direct(&self, admission: Admission) -> Result<(), RateLimitExceeded> {
        let mut inner = self.state.inner.lock();
        // Sample the clock while holding the admission lock: a timestamp taken
        // before a contended lock would record the admission earlier than it
        // happened and could expire it before a real rolling window elapses.
        let now = Instant::now();
        let config = self.config();
        if !inner.cooldown_retry_after(now).is_zero() {
            return Err(RateLimitExceeded {
                kind: admission.kind(),
                retry_after: inner.capacity_retry_after(config, admission, now),
                reason: RateLimitReason::ProviderCooldown,
            });
        }
        if !inner.waiters.is_empty(admission) {
            let retry_after = inner.capacity_retry_after(config, admission, now);
            return Err(RateLimitExceeded {
                kind: admission.kind(),
                retry_after,
                reason: RateLimitReason::QueueBusy,
            });
        }
        inner.try_admit(config, admission, now).map(|_entry_id| ())
    }

    /// Waits asynchronously until one ordinary request in `kind` may be admitted.
    ///
    /// Admission is first-in-first-out with other ordinary waiters of the same
    /// category. The window entry is created and committed together, with the
    /// commit revalidating and re-anchoring it at the commit instant under the
    /// window lock; if that entry aged out or
    /// was superseded before the commit could run (for example after a
    /// scheduling delay), the waiter rejoins its class queue and waits for a
    /// fresh admission instead of returning with stale consumption. The window
    /// entry is consumed immediately before this method returns; callers that
    /// may fail before sending should use [`Self::acquire_until`] and commit
    /// the returned `RatePermit` only immediately before the outbound attempt.
    ///
    /// # Cancel safety
    ///
    /// Dropping the future while it is queued removes the waiter and leaves no
    /// reservation behind. Capacity is consumed only when admission succeeds.
    ///
    /// # Runtime
    ///
    /// Requires a caller-owned Tokio runtime with the time driver enabled. If
    /// the admission must wait and no current timer is set, the wait panics
    /// inside `tokio::time::sleep`.
    pub async fn acquire(&self, kind: RateLimitKind) {
        loop {
            let permit = self
                .acquire_permit_infinite(Admission::Ordinary(kind))
                .await;
            if permit.commit().is_ok() {
                return;
            }
        }
    }

    /// Waits asynchronously for one exit-class order-mutation admission.
    ///
    /// Exit waiters are first-in-first-out among themselves and are not blocked
    /// by ordinary waiters. The aggregate order-mutation limit applies and the
    /// exit reserve is usable. As with [`Self::acquire`], the entry is created
    /// and committed together and a stale entry is retried rather than
    /// returned; use [`Self::acquire_exit_until`] for an uncommitted permit.
    ///
    /// # Cancel safety
    ///
    /// Dropping the future while it is queued removes the waiter and leaves no
    /// reservation behind.
    ///
    /// # Runtime
    ///
    /// Requires a caller-owned Tokio runtime with the time driver enabled. If
    /// the admission must wait and no current timer is set, the wait panics
    /// inside `tokio::time::sleep`.
    pub async fn acquire_exit(&self) {
        loop {
            let permit = self.acquire_permit_infinite(Admission::Exit).await;
            if permit.commit().is_ok() {
                return;
            }
        }
    }

    /// Waits for one ordinary request in `kind` until `deadline`, returning an
    /// uncommitted `RatePermit`.
    ///
    /// `deadline` is an absolute instant on the Tokio monotonic clock.
    /// Admission is first-in-first-out with other ordinary waiters of the same
    /// category and never happens at or after `deadline`. If the deadline
    /// elapses while the request is queued or waiting for window capacity, the
    /// waiter is removed, no capacity is consumed, and the result is
    /// [`RateLimitExceeded`] with `RateLimitReason::DeadlineElapsed`; its
    /// `retry_after` accounts for the provider cooldown and rolling-window
    /// delay at that moment. Dropping the returned permit without committing
    /// refunds the entry; `RatePermit::commit` checks the deadline again and
    /// revalidates and re-anchors the window entry at commit time before
    /// consuming it (a stale permit may be re-admitted or refused; see
    /// [`RatePermit::commit`]).
    ///
    /// # Cancel safety
    ///
    /// Dropping the future while waiting removes the waiter and leaves no
    /// reservation behind. Dropping it after a permit is returned refunds the
    /// entry unless it was committed.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimitExceeded`] with `RateLimitReason::DeadlineElapsed`
    /// when `deadline` has elapsed before admission.
    ///
    /// # Runtime
    ///
    /// Requires a caller-owned Tokio runtime with the time driver enabled. If
    /// the admission must wait and no current timer is set, the wait panics
    /// inside `tokio::time::sleep`.
    pub async fn acquire_until(
        &self,
        kind: RateLimitKind,
        deadline: Instant,
    ) -> Result<RatePermit, RateLimitExceeded> {
        self.acquire_permit_until(Admission::Ordinary(kind), deadline)
            .await
    }

    /// Waits for one exit-class order-mutation admission until `deadline`,
    /// returning an uncommitted `RatePermit`.
    ///
    /// `deadline` is an absolute instant on the Tokio monotonic clock. Exit
    /// waiters are first-in-first-out among themselves and are not blocked by
    /// ordinary waiters; the aggregate order-mutation limit applies. The
    /// admission never happens at or after `deadline`; deadline expiry removes
    /// the waiter, consumes no capacity, and returns
    /// `RateLimitReason::DeadlineElapsed`. Dropping an uncommitted permit
    /// refunds its entry; `RatePermit::commit` checks the deadline again and
    /// revalidates and re-anchors the window entry at commit time before
    /// consuming it (a stale permit may be re-admitted or refused; see
    /// [`RatePermit::commit`]).
    ///
    /// # Cancel safety
    ///
    /// Dropping the future while waiting removes the waiter and leaves no
    /// reservation behind. Dropping it after a permit is returned refunds the
    /// entry unless it was committed.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimitExceeded`] with `RateLimitReason::DeadlineElapsed`
    /// when `deadline` has elapsed before admission.
    ///
    /// # Runtime
    ///
    /// Requires a caller-owned Tokio runtime with the time driver enabled. If
    /// the admission must wait and no current timer is set, the wait panics
    /// inside `tokio::time::sleep`.
    pub async fn acquire_exit_until(
        &self,
        deadline: Instant,
    ) -> Result<RatePermit, RateLimitExceeded> {
        self.acquire_permit_until(Admission::Exit, deadline).await
    }

    fn register_waiter(&self, admission: Admission) -> (WaiterGuard, u64, Arc<Notify>) {
        let notify = Arc::new(Notify::new());
        let id = {
            let mut inner = self.state.inner.lock();
            let id = inner.allocate_id();
            inner.waiters.push(
                admission,
                Waiter {
                    id,
                    notify: Arc::clone(&notify),
                },
            );
            id
        };
        let guard = WaiterGuard {
            state: Arc::clone(&self.state),
            admission,
            id,
            active: true,
        };
        (guard, id, notify)
    }

    fn infinite_step(
        &self,
        guard: &mut WaiterGuard,
        admission: Admission,
        waiter_id: u64,
    ) -> InfiniteStep {
        let mut inner = self.state.inner.lock();
        let now = Instant::now();
        if inner.waiters.is_front(admission, waiter_id) {
            match inner.try_admit(self.config(), admission, now) {
                Ok(entry_id) => {
                    let next = guard.remove(&mut inner);
                    let permit = RatePermit {
                        limiter: self.clone(),
                        admission,
                        entry_id,
                        deadline: None,
                        committed: false,
                    };
                    InfiniteStep::Admitted { permit, next }
                }
                Err(exceeded) => InfiniteStep::Wait(Some(exceeded.retry_after)),
            }
        } else {
            InfiniteStep::Wait(None)
        }
    }

    async fn acquire_permit_infinite(&self, admission: Admission) -> RatePermit {
        let (mut guard, waiter_id, waiter_notify) = self.register_waiter(admission);
        loop {
            let notified = waiter_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match self.infinite_step(&mut guard, admission, waiter_id) {
                InfiniteStep::Admitted { permit, next } => {
                    drop(guard);
                    wake_waiters(next);
                    return permit;
                }
                InfiniteStep::Wait(duration) => match duration {
                    Some(duration) => {
                        tokio::select! {
                            () = &mut notified => {}
                            // Recheck exceptionally long cooldowns periodically
                            // without converting their full duration into an
                            // unrepresentable absolute timer deadline.
                            () = tokio::time::sleep(duration.min(Duration::from_hours(24))) => {}
                        }
                    }
                    None => notified.await,
                },
            }
        }
    }

    async fn acquire_permit_until(
        &self,
        admission: Admission,
        deadline: Instant,
    ) -> Result<RatePermit, RateLimitExceeded> {
        {
            let mut inner = self.state.inner.lock();
            let now = Instant::now();
            if now >= deadline {
                let retry_after = inner.capacity_retry_after(self.config(), admission, now);
                return Err(RateLimitExceeded {
                    kind: admission.kind(),
                    retry_after,
                    reason: RateLimitReason::DeadlineElapsed,
                });
            }
        }
        let (mut guard, waiter_id, waiter_notify) = self.register_waiter(admission);
        loop {
            let notified = waiter_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let step = {
                let mut inner = self.state.inner.lock();
                let now = Instant::now();
                if now >= deadline {
                    let next = guard.remove(&mut inner);
                    let retry_after = inner.capacity_retry_after(self.config(), admission, now);
                    UntilStep::TimedOut { next, retry_after }
                } else if inner.waiters.is_front(admission, waiter_id) {
                    match inner.try_admit(self.config(), admission, now) {
                        Ok(entry_id) => {
                            let next = guard.remove(&mut inner);
                            let permit = RatePermit {
                                limiter: self.clone(),
                                admission,
                                entry_id,
                                deadline: Some(deadline),
                                committed: false,
                            };
                            UntilStep::Admitted { permit, next }
                        }
                        Err(exceeded) => {
                            let remaining = deadline.saturating_duration_since(now);
                            UntilStep::Wait(remaining.min(exceeded.retry_after))
                        }
                    }
                } else {
                    UntilStep::Wait(deadline.saturating_duration_since(now))
                }
            };
            match step {
                UntilStep::Admitted { permit, next } => {
                    drop(guard);
                    wake_waiters(next);
                    return Ok(permit);
                }
                UntilStep::TimedOut { next, retry_after } => {
                    drop(guard);
                    wake_waiters(next);
                    return Err(RateLimitExceeded {
                        kind: admission.kind(),
                        retry_after,
                        reason: RateLimitReason::DeadlineElapsed,
                    });
                }
                UntilStep::Wait(duration) => {
                    tokio::select! {
                        () = &mut notified => {}
                        () = tokio::time::sleep(duration) => {}
                    }
                }
            }
        }
    }
}

/// Builds a limiter with the US production defaults from
/// [`RateLimitConfig::default`]. Built-in region/environment budgets come from
/// [`RateLimitConfig::for_region`]; unpublished regional values use the US
/// default for that environment. Use [`RateLimiter::new`] for either.
impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(RateLimitConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Barrier, mpsc},
        task::Poll,
        thread,
        time::Duration,
    };

    use super::*;
    use crate::core::{
        error::ConfigurationError,
        rate::{DEFAULT_MAX_EXIT_RESERVE, RateLimit, RateLimitReason},
    };

    const DOCUMENTED_KINDS: [RateLimitKind; 10] = RateLimitKind::ALL;

    fn single_limit_config(limit: RateLimit) -> RateLimitConfig {
        RateLimitConfig::new(limit, limit, limit, limit)
            .with_market_streaming(limit)
            .with_instruments(limit)
            .with_account_list(limit)
            .with_account_balance(limit)
            .with_account_positions(limit)
            .with_order_preview(limit)
    }

    fn config_with_order_limit(order_requests: usize) -> RateLimitConfig {
        RateLimitConfig::default()
            .with_order_mutation(
                RateLimit::new(order_requests, Duration::from_secs(60))
                    .unwrap_or_else(|error| panic!("fixture order limit must be valid: {error}")),
            )
            .unwrap_or_else(|error| panic!("fixture order limit must be valid: {error}"))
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
    fn default_limits_are_the_us_production_defaults() {
        let config = RateLimitConfig::default();
        assert_eq!(
            config.market_data(),
            RateLimit::new(60, Duration::from_secs(60))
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
            RateLimit::new(10, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
        );
        assert_eq!(config.exit_reserve(), 0);
        assert_eq!(config.max_exit_reserve(), DEFAULT_MAX_EXIT_RESERVE);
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

    // Real-time, multi-threaded on purpose: the property under test is the
    // ordering of `Instant::now()` relative to acquiring a contended parking_lot
    // lock, which Tokio's paused clock and single-threaded test tasks cannot
    // control. The main thread holds the admission lock for `window + 50ms`
    // (250ms) to give the worker's pre-lock clock sample a large, deterministic
    // staleness bound; the worker signals before calling `try_acquire` so it is
    // expected to block on the lock during that hold. Bounds/limits: the test
    // costs about 250ms of wall time and assumes the worker reaches the lock
    // during the hold; if the scheduler delayed the worker past the release,
    // the old pre-lock sample would also be fresh and the regression would not
    // be exercised. The 50ms margin above the 200ms window makes the intended
    // stale sample old enough that ordinary scheduling jitter does not mask it.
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
    fn exit_reserve_defaults_to_zero_and_default_max_is_fifty() {
        let config = config_with_order_limit(600);
        assert_eq!(config.exit_reserve(), 0);
        assert_eq!(config.max_exit_reserve(), DEFAULT_MAX_EXIT_RESERVE);
        assert_eq!(
            config
                .with_exit_reserve(DEFAULT_MAX_EXIT_RESERVE)
                .unwrap_or_else(|error| panic!("maximum reserve must be valid: {error}"))
                .exit_reserve(),
            DEFAULT_MAX_EXIT_RESERVE
        );
        assert!(matches!(
            config.with_exit_reserve(DEFAULT_MAX_EXIT_RESERVE + 1),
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
    fn configured_max_exit_reserve_controls_reserve_validation() {
        let config = config_with_order_limit(600);
        let raised = config
            .with_max_exit_reserve(75)
            .unwrap_or_else(|error| panic!("custom maximum must be valid: {error}"));
        assert_eq!(raised.max_exit_reserve(), 75);
        assert_eq!(raised.exit_reserve(), 0);

        let at_max = raised.with_exit_reserve(75).unwrap_or_else(|error| {
            panic!("reserve at the configured maximum must be valid: {error}")
        });
        assert_eq!(at_max.exit_reserve(), 75);
        assert_eq!(at_max.max_exit_reserve(), 75);
        assert!(matches!(
            raised.with_exit_reserve(76),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum
            ))
        ));

        let unchanged = at_max
            .with_max_exit_reserve(75)
            .unwrap_or_else(|error| panic!("an equal maximum must be valid: {error}"));
        assert_eq!(unchanged.exit_reserve(), 75);
        assert_eq!(unchanged.max_exit_reserve(), 75);
        assert!(matches!(
            at_max.with_max_exit_reserve(74),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum
            ))
        ));
        assert_eq!(at_max.exit_reserve(), 75);
        assert_eq!(at_max.max_exit_reserve(), 75);

        let limited_limit = RateLimit::new(60, Duration::from_secs(60))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let limited = raised
            .with_order_mutation(limited_limit)
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        assert!(matches!(
            limited.with_exit_reserve(60),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity
            ))
        ));
        assert_eq!(
            limited
                .with_exit_reserve(59)
                .unwrap_or_else(|error| panic!("reserve below the limit must be valid: {error}"))
                .exit_reserve(),
            59
        );

        let zero_max = config
            .with_max_exit_reserve(0)
            .unwrap_or_else(|error| panic!("zero maximum must be valid at zero reserve: {error}"));
        assert_eq!(zero_max.max_exit_reserve(), 0);
        assert!(matches!(
            zero_max.with_exit_reserve(1),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum
            ))
        ));
    }

    #[test]
    fn runtime_set_exit_reserve_respects_the_configured_maximum() {
        let limit = RateLimit::new(200, Duration::from_secs(60))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let config = RateLimitConfig::default()
            .with_order_mutation(limit)
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
            .with_max_exit_reserve(75)
            .unwrap_or_else(|error| panic!("custom maximum must be valid: {error}"));
        let limiter = RateLimiter::new(config);
        assert_eq!(limiter.config().max_exit_reserve(), 75);
        limiter.set_exit_reserve(75).unwrap_or_else(|error| {
            panic!("reserve at the configured maximum must be accepted: {error}")
        });
        assert_eq!(limiter.config().exit_reserve(), 75);
        assert_eq!(limiter.config().max_exit_reserve(), 75);
        assert!(matches!(
            limiter.set_exit_reserve(76),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum
            ))
        ));
        assert_eq!(limiter.config().exit_reserve(), 75);
        assert_eq!(limiter.config().max_exit_reserve(), 75);

        let smaller_limit = RateLimit::new(60, Duration::from_secs(60))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let capped_limiter = RateLimiter::new(
            RateLimitConfig::default()
                .with_max_exit_reserve(75)
                .unwrap_or_else(|error| panic!("custom maximum must be valid: {error}"))
                .with_order_mutation(smaller_limit)
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        );
        assert_eq!(capped_limiter.config().max_exit_reserve(), 75);
        assert!(matches!(
            capped_limiter.set_exit_reserve(60),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity
            ))
        ));
        capped_limiter
            .set_exit_reserve(59)
            .unwrap_or_else(|error| panic!("reserve below the limit must be accepted: {error}"));
        assert_eq!(capped_limiter.config().exit_reserve(), 59);
        assert_eq!(capped_limiter.config().max_exit_reserve(), 75);
    }

    #[test]
    fn reducing_the_order_mutation_limit_below_the_reserve_is_rejected() {
        let reserved = config_with_order_limit(600)
            .with_exit_reserve(DEFAULT_MAX_EXIT_RESERVE)
            .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
        let too_small = RateLimit::new(DEFAULT_MAX_EXIT_RESERVE, Duration::from_secs(60))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        assert!(matches!(
            reserved.with_order_mutation(too_small),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExhaustsCapacity
            ))
        ));
        assert_eq!(reserved.exit_reserve(), DEFAULT_MAX_EXIT_RESERVE);
        assert_eq!(reserved.order_mutation().max_requests(), 600);

        let one_ordinary_slot =
            RateLimit::new(DEFAULT_MAX_EXIT_RESERVE + 1, Duration::from_secs(60))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let adjusted = reserved
            .with_order_mutation(one_ordinary_slot)
            .unwrap_or_else(|error| panic!("reserve below the new limit must be valid: {error}"));
        assert_eq!(adjusted.exit_reserve(), DEFAULT_MAX_EXIT_RESERVE);
        assert_eq!(adjusted.ordinary_order_mutation_capacity(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn builder_sequence_cannot_drop_ordinary_capacity_to_zero() {
        let reserved = config_with_order_limit(600)
            .with_exit_reserve(DEFAULT_MAX_EXIT_RESERVE)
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
            .with_order_mutation(limit)
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
            .with_exit_reserve(2)
            .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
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
            .with_exit_reserve(DEFAULT_MAX_EXIT_RESERVE)
            .unwrap_or_else(|error| panic!("maximum reserve must be valid: {error}"));
        let limiter = RateLimiter::new(config);
        for _ in 0..10 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_err());
        for _ in 0..DEFAULT_MAX_EXIT_RESERVE {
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
            limiter.set_exit_reserve(DEFAULT_MAX_EXIT_RESERVE + 1),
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

    fn deadline_after(seconds: u64) -> Instant {
        tokio::time::Instant::now() + Duration::from_secs(seconds)
    }

    fn ready_permit(poll: Poll<Result<RatePermit, RateLimitExceeded>>) -> RatePermit {
        match poll {
            Poll::Ready(Ok(permit)) => permit,
            Poll::Ready(Err(error)) => panic!("expected an admitted permit, got refusal: {error}"),
            Poll::Pending => panic!("expected admission to be ready"),
        }
    }

    fn ready_refusal(poll: Poll<Result<RatePermit, RateLimitExceeded>>) -> RateLimitExceeded {
        match poll {
            Poll::Ready(Err(error)) => error,
            Poll::Ready(Ok(_permit)) => panic!("expected a refusal, got an admitted permit"),
            Poll::Pending => panic!("expected the refusal to be ready"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_async_admission_is_fifo() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        let deadline = deadline_after(60);
        let first = limiter.acquire_until(RateLimitKind::Auth, deadline);
        let second = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(first, second);
        assert!(matches!(futures_util::poll!(first.as_mut()), Poll::Pending));
        assert!(matches!(
            futures_util::poll!(second.as_mut()),
            Poll::Pending
        ));

        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(
            matches!(futures_util::poll!(second.as_mut()), Poll::Pending),
            "a later waiter must not be admitted before the earlier head"
        );
        let permit = ready_permit(futures_util::poll!(first.as_mut()));
        assert_eq!(permit.kind(), RateLimitKind::Auth);
        permit.commit().unwrap_or_else(|error| {
            panic!("first admission must commit before its deadline: {error}")
        });
        assert!(
            matches!(futures_util::poll!(second.as_mut()), Poll::Pending),
            "the first admission must consume the single slot in this window"
        );

        tokio::time::advance(Duration::from_secs(10)).await;
        let permit = ready_permit(futures_util::poll!(second.as_mut()));
        permit.commit().unwrap_or_else(|error| {
            panic!("second admission must commit before its deadline: {error}")
        });
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn direct_try_acquire_does_not_overtake_a_queued_waiter() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        let deadline = deadline_after(60);
        let waiter = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(waiter);
        assert!(matches!(
            futures_util::poll!(waiter.as_mut()),
            Poll::Pending
        ));

        tokio::time::advance(Duration::from_secs(10)).await;
        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("direct try must refuse while a waiter is queued"));
        assert_eq!(refusal.reason, RateLimitReason::QueueBusy);
        assert_eq!(refusal.kind, RateLimitKind::Auth);
        assert_eq!(
            refusal.retry_after,
            Duration::ZERO,
            "the window had capacity; the refusal came from the queue"
        );
        let permit = ready_permit(futures_util::poll!(waiter.as_mut()));
        assert_eq!(
            permit.kind(),
            RateLimitKind::Auth,
            "the queued waiter must still be the one admitted"
        );
        permit
            .commit()
            .unwrap_or_else(|error| panic!("queued admission must commit: {error}"));

        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("the waiter's admission must consume the slot"));
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(refusal.retry_after, Duration::from_secs(10));
    }

    #[tokio::test(start_paused = true)]
    async fn exit_async_admission_is_fifo_and_direct_exit_cannot_overtake() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire_exit().is_ok());
        let deadline = deadline_after(60);
        let first = limiter.acquire_exit_until(deadline);
        let second = limiter.acquire_exit_until(deadline);
        tokio::pin!(first, second);
        assert!(matches!(futures_util::poll!(first.as_mut()), Poll::Pending));
        assert!(matches!(
            futures_util::poll!(second.as_mut()),
            Poll::Pending
        ));

        tokio::time::advance(Duration::from_secs(10)).await;
        let refusal = limiter.try_acquire_exit().err().unwrap_or_else(|| {
            panic!("direct exit try must refuse while an exit waiter is queued")
        });
        assert_eq!(refusal.reason, RateLimitReason::QueueBusy);
        assert_eq!(refusal.kind, RateLimitKind::OrderMutation);
        assert!(
            matches!(futures_util::poll!(second.as_mut()), Poll::Pending),
            "a later exit waiter must not be admitted before the exit head"
        );
        let permit = ready_permit(futures_util::poll!(first.as_mut()));
        assert!(permit.is_exit());
        assert_eq!(permit.kind(), RateLimitKind::OrderMutation);
        permit
            .commit()
            .unwrap_or_else(|error| panic!("first exit admission must commit: {error}"));
        tokio::time::advance(Duration::from_secs(10)).await;
        let permit = ready_permit(futures_util::poll!(second.as_mut()));
        assert!(permit.is_exit());
        permit
            .commit()
            .unwrap_or_else(|error| panic!("second exit admission must commit: {error}"));
    }

    #[tokio::test(start_paused = true)]
    async fn exit_waiters_use_the_reserve_while_an_ordinary_waiter_is_queued() {
        let limiter = reserved_limiter(5, 2);
        for _ in 0..3 {
            assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
        }
        let deadline = deadline_after(60);
        let ordinary = limiter.acquire_until(RateLimitKind::OrderMutation, deadline);
        tokio::pin!(ordinary);
        assert!(matches!(
            futures_util::poll!(ordinary.as_mut()),
            Poll::Pending
        ));

        let exit = limiter.acquire_exit_until(deadline);
        tokio::pin!(exit);
        let first_exit = ready_permit(futures_util::poll!(exit.as_mut()));
        assert!(first_exit.is_exit());
        first_exit
            .commit()
            .unwrap_or_else(|error| panic!("exit admission must commit: {error}"));
        assert!(
            matches!(futures_util::poll!(ordinary.as_mut()), Poll::Pending),
            "an exit using the reserve must not release ordinary capacity"
        );

        let second_exit = limiter.acquire_exit_until(deadline);
        tokio::pin!(second_exit);
        let second_exit = ready_permit(futures_util::poll!(second_exit.as_mut()));
        second_exit
            .commit()
            .unwrap_or_else(|error| panic!("reserved exit admission must commit: {error}"));

        let third_exit = limiter.acquire_exit_until(deadline);
        tokio::pin!(third_exit);
        assert!(matches!(
            futures_util::poll!(third_exit.as_mut()),
            Poll::Pending
        ));
        assert!(matches!(
            futures_util::poll!(ordinary.as_mut()),
            Poll::Pending
        ));

        tokio::time::advance(Duration::from_secs(10)).await;
        let ordinary_permit = ready_permit(futures_util::poll!(ordinary.as_mut()));
        assert!(!ordinary_permit.is_exit());
        assert_eq!(ordinary_permit.kind(), RateLimitKind::OrderMutation);
        ordinary_permit
            .commit()
            .unwrap_or_else(|error| panic!("ordinary admission must commit: {error}"));
        let exit_permit = ready_permit(futures_util::poll!(third_exit.as_mut()));
        assert!(exit_permit.is_exit());
        exit_permit
            .commit()
            .unwrap_or_else(|error| panic!("exit admission after the window must commit: {error}"));
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_an_uncommitted_permit_refunds_and_wakes_waiters() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(60);
        let acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(acquire);
        let permit = ready_permit(futures_util::poll!(acquire.as_mut()));
        assert!(!permit.is_expired());

        let waiter = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(waiter);
        assert!(matches!(
            futures_util::poll!(waiter.as_mut()),
            Poll::Pending
        ));
        drop(permit);
        let waiter_permit = ready_permit(futures_util::poll!(waiter.as_mut()));
        waiter_permit
            .commit()
            .unwrap_or_else(|error| panic!("woken waiter admission must commit: {error}"));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());

        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn committing_a_permit_keeps_the_window_entry() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(60);
        let acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(acquire);
        let permit = ready_permit(futures_util::poll!(acquire.as_mut()));
        permit
            .commit()
            .unwrap_or_else(|error| panic!("permit must commit before its deadline: {error}"));

        let waiter = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(waiter);
        assert!(matches!(
            futures_util::poll!(waiter.as_mut()),
            Poll::Pending
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());

        tokio::time::advance(Duration::from_secs(10)).await;
        let waiter_permit = ready_permit(futures_util::poll!(waiter.as_mut()));
        waiter_permit
            .commit()
            .unwrap_or_else(|error| panic!("waiter admission must commit: {error}"));
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_expiry_removes_the_waiter_without_consuming_capacity() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        let deadline = deadline_after(5);
        let waiting = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(waiting);
        assert!(matches!(
            futures_util::poll!(waiting.as_mut()),
            Poll::Pending
        ));

        tokio::time::advance(Duration::from_secs(5)).await;
        let refusal = ready_refusal(futures_util::poll!(waiting.as_mut()));
        assert_eq!(refusal.reason, RateLimitReason::DeadlineElapsed);
        assert_eq!(refusal.kind, RateLimitKind::Auth);
        assert_eq!(
            refusal.retry_after,
            Duration::from_secs(5),
            "the original window entry expires five seconds after the deadline"
        );
        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("the timed-out waiter must not have consumed capacity"));
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(refusal.retry_after, Duration::from_secs(5));

        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_ok(),
            "exactly the original admission must expire; the timeout consumed nothing"
        );
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn elapsed_deadline_refuses_without_consuming_capacity() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = tokio::time::Instant::now();
        let refusal = limiter
            .acquire_until(RateLimitKind::Auth, deadline)
            .await
            .err()
            .unwrap_or_else(|| panic!("an elapsed deadline must refuse"));
        assert_eq!(refusal.reason, RateLimitReason::DeadlineElapsed);
        assert_eq!(refusal.retry_after, Duration::ZERO);
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_ok(),
            "a refused deadline attempt must not consume capacity"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn commit_after_the_deadline_refuses_and_refunds_the_permit() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(5);
        let acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(acquire);
        let permit = ready_permit(futures_util::poll!(acquire.as_mut()));
        assert!(!permit.is_expired());
        assert_eq!(permit.deadline(), Some(deadline));

        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(permit.is_expired());
        let refusal = permit
            .commit()
            .err()
            .unwrap_or_else(|| panic!("a permit at its deadline must not commit"));
        assert_eq!(refusal.reason, RateLimitReason::DeadlineElapsed);
        assert_eq!(refusal.kind, RateLimitKind::Auth);
        assert_eq!(refusal.retry_after, Duration::ZERO);
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_ok(),
            "the refused commit must have refunded the window entry"
        );
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_queue_head_wakes_the_next_waiter_without_consuming_capacity() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        let deadline = deadline_after(60);
        let mut first = Box::pin(limiter.acquire_until(RateLimitKind::Auth, deadline));
        let mut second = std::pin::pin!(limiter.acquire_until(RateLimitKind::Auth, deadline));
        assert!(matches!(futures_util::poll!(first.as_mut()), Poll::Pending));
        assert!(matches!(
            futures_util::poll!(second.as_mut()),
            Poll::Pending
        ));

        tokio::time::advance(Duration::from_secs(10)).await;
        drop(first);
        let permit = ready_permit(futures_util::poll!(second.as_mut()));
        permit
            .commit()
            .unwrap_or_else(|error| panic!("the next waiter must commit: {error}"));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn refund_removes_the_entry_and_recomputes_retry_after() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(3, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(60);
        let first = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(first);
        let first = ready_permit(futures_util::poll!(first.as_mut()));

        tokio::time::advance(Duration::from_secs(1)).await;
        let second = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(second);
        let second = ready_permit(futures_util::poll!(second.as_mut()));

        tokio::time::advance(Duration::from_secs(1)).await;
        let third = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(third);
        let third = ready_permit(futures_util::poll!(third.as_mut()));
        let full = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("three admissions must fill the window"));
        assert_eq!(full.retry_after, Duration::from_secs(8));

        drop(first);
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_ok(),
            "the refund must free one slot"
        );
        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("the window must be full again"));
        assert_eq!(
            refusal.retry_after,
            Duration::from_secs(9),
            "the refunded entry must no longer count toward the retry math"
        );
        second
            .commit()
            .unwrap_or_else(|error| panic!("second permit must commit: {error}"));
        third
            .commit()
            .unwrap_or_else(|error| panic!("third permit must commit: {error}"));
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_timeout_removes_the_head_and_advances_the_queue() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        let first_deadline = deadline_after(5);
        let second_deadline = deadline_after(60);
        let first = limiter.acquire_until(RateLimitKind::Auth, first_deadline);
        let second = limiter.acquire_until(RateLimitKind::Auth, second_deadline);
        tokio::pin!(first, second);
        assert!(matches!(futures_util::poll!(first.as_mut()), Poll::Pending));
        assert!(matches!(
            futures_util::poll!(second.as_mut()),
            Poll::Pending
        ));

        tokio::time::advance(Duration::from_secs(5)).await;
        let refusal = ready_refusal(futures_util::poll!(first.as_mut()));
        assert_eq!(refusal.reason, RateLimitReason::DeadlineElapsed);
        assert!(
            matches!(futures_util::poll!(second.as_mut()), Poll::Pending),
            "the next waiter must wait for window capacity, not for the timed-out head"
        );

        tokio::time::advance(Duration::from_secs(5)).await;
        let permit = ready_permit(futures_util::poll!(second.as_mut()));
        permit
            .commit()
            .unwrap_or_else(|error| panic!("second admission must commit: {error}"));
    }

    #[test]
    fn permit_and_limiter_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<RatePermit>();
        assert_send_sync::<RateLimiter>();
    }

    #[tokio::test(start_paused = true)]
    async fn refunding_an_ordinary_permit_wakes_an_exit_waiter() {
        let limiter = reserved_limiter(3, 1);
        let deadline = deadline_after(60);
        let first = limiter.acquire_until(RateLimitKind::OrderMutation, deadline);
        tokio::pin!(first);
        let first = ready_permit(futures_util::poll!(first.as_mut()));
        let second = limiter.acquire_until(RateLimitKind::OrderMutation, deadline);
        tokio::pin!(second);
        let second = ready_permit(futures_util::poll!(second.as_mut()));
        let exit = limiter.acquire_exit_until(deadline);
        tokio::pin!(exit);
        let exit = ready_permit(futures_util::poll!(exit.as_mut()));

        let exit_waiter = limiter.acquire_exit_until(deadline);
        tokio::pin!(exit_waiter);
        assert!(matches!(
            futures_util::poll!(exit_waiter.as_mut()),
            Poll::Pending
        ));
        drop(second);
        let woken = ready_permit(futures_util::poll!(exit_waiter.as_mut()));
        assert!(woken.is_exit());
        woken
            .commit()
            .unwrap_or_else(|error| panic!("woken exit admission must commit: {error}"));
        first
            .commit()
            .unwrap_or_else(|error| panic!("first permit must commit: {error}"));
        exit.commit()
            .unwrap_or_else(|error| panic!("exit permit must commit: {error}"));
    }

    #[tokio::test(start_paused = true)]
    async fn commit_after_the_window_re_admits_a_fresh_slot_when_capacity_is_free() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(60);
        let acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(acquire);
        let permit = ready_permit(futures_util::poll!(acquire.as_mut()));

        tokio::time::advance(Duration::from_secs(10)).await;
        permit.commit().unwrap_or_else(|error| {
            panic!("a stale permit with free capacity must re-admit: {error}")
        });
        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("the fresh re-admission must occupy the new window"));
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(refusal.retry_after, Duration::from_secs(10));

        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn commit_after_the_window_does_not_duplicate_a_competing_admission() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(60);
        let acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(acquire);
        let permit = ready_permit(futures_util::poll!(acquire.as_mut()));

        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_ok(),
            "a competing admission at the next window must succeed"
        );
        let refusal = permit.commit().err().unwrap_or_else(|| {
            panic!("a stale permit must not be consumed alongside the competitor")
        });
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(refusal.kind, RateLimitKind::Auth);
        assert_eq!(refusal.retry_after, Duration::from_secs(10));

        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("the competing admission must still be preserved"));
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(refusal.retry_after, Duration::from_secs(10));

        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn stale_permit_commit_does_not_overtake_a_queued_waiter() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(60);
        let acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(acquire);
        let permit = ready_permit(futures_util::poll!(acquire.as_mut()));
        let waiter = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(waiter);
        assert!(matches!(
            futures_util::poll!(waiter.as_mut()),
            Poll::Pending
        ));

        tokio::time::advance(Duration::from_secs(10)).await;
        let refusal = permit
            .commit()
            .err()
            .unwrap_or_else(|| panic!("a stale permit must not overtake the queued waiter"));
        assert_eq!(refusal.reason, RateLimitReason::QueueBusy);
        assert_eq!(refusal.retry_after, Duration::ZERO);
        let waiter_permit = ready_permit(futures_util::poll!(waiter.as_mut()));
        waiter_permit
            .commit()
            .unwrap_or_else(|error| panic!("queued waiter admission must commit: {error}"));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn acquire_commits_a_fresh_slot_after_waiting() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
        let acquire = limiter.acquire(RateLimitKind::Auth);
        tokio::pin!(acquire);
        assert!(matches!(
            futures_util::poll!(acquire.as_mut()),
            Poll::Pending
        ));
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(matches!(
            futures_util::poll!(acquire.as_mut()),
            Poll::Ready(())
        ));
        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("acquire must have consumed a fresh slot"));
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(refusal.retry_after, Duration::from_secs(10));

        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn acquire_exit_commits_a_fresh_slot_after_waiting() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        assert!(limiter.try_acquire_exit().is_ok());
        let acquire = limiter.acquire_exit();
        tokio::pin!(acquire);
        assert!(matches!(
            futures_util::poll!(acquire.as_mut()),
            Poll::Pending
        ));
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(matches!(
            futures_util::poll!(acquire.as_mut()),
            Poll::Ready(())
        ));
        let refusal = limiter
            .try_acquire_exit()
            .err()
            .unwrap_or_else(|| panic!("acquire_exit must have consumed a fresh slot"));
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(refusal.kind, RateLimitKind::OrderMutation);
        assert_eq!(refusal.retry_after, Duration::from_secs(10));

        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(limiter.try_acquire_exit().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn commit_re_anchors_a_current_entry_at_commit_time() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(1, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(60);
        let acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(acquire);
        let permit = ready_permit(futures_util::poll!(acquire.as_mut()));

        tokio::time::advance(Duration::from_millis(9_900)).await;
        permit
            .commit()
            .unwrap_or_else(|error| panic!("a current permit must commit: {error}"));
        tokio::time::advance(Duration::from_millis(200)).await;
        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| {
                panic!("the committed entry must be anchored at commit time, not admission time")
            });
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(refusal.retry_after, Duration::from_millis(9_800));

        tokio::time::advance(Duration::from_millis(9_800)).await;
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_ok(),
            "the re-anchored window must reopen at commit + window"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn re_anchoring_a_current_entry_preserves_window_order_and_capacity() {
        let limiter = RateLimiter::new(single_limit_config(
            RateLimit::new(2, Duration::from_secs(10))
                .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}")),
        ));
        let deadline = deadline_after(60);
        let first_acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(first_acquire);
        let first = ready_permit(futures_util::poll!(first_acquire.as_mut()));

        tokio::time::advance(Duration::from_secs(2)).await;
        let second_acquire = limiter.acquire_until(RateLimitKind::Auth, deadline);
        tokio::pin!(second_acquire);
        let second = ready_permit(futures_util::poll!(second_acquire.as_mut()));
        second
            .commit()
            .unwrap_or_else(|error| panic!("second permit must commit: {error}"));

        tokio::time::advance(Duration::from_secs(6)).await;
        first
            .commit()
            .unwrap_or_else(|error| panic!("first permit must commit: {error}"));
        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("the re-anchored window must still be full"));
        assert_eq!(refusal.reason, RateLimitReason::WindowFull);
        assert_eq!(
            refusal.retry_after,
            Duration::from_secs(4),
            "retry timing must follow the remaining t=2 entry, not the old t=0 entry"
        );

        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(
            limiter.try_acquire(RateLimitKind::Auth).is_ok(),
            "capacity must reopen when the older remaining entry expires"
        );
        let refusal = limiter
            .try_acquire(RateLimitKind::Auth)
            .err()
            .unwrap_or_else(|| panic!("the new admission must fill the window"));
        assert_eq!(
            refusal.retry_after,
            Duration::from_secs(6),
            "the re-anchored t=8 entry must be the oldest of the two current entries"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn widening_a_policy_waits_until_discarded_history_is_irrelevant() {
        let short_limit = RateLimit::new(1, Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let short = RateLimiter::new(single_limit_config(short_limit));
        assert!(short.try_acquire(RateLimitKind::Auth).is_ok());
        tokio::time::advance(Duration::from_secs(11)).await;
        assert!(short.try_acquire(RateLimitKind::Auth).is_ok());

        let long_limit = RateLimit::new(2, Duration::from_secs(30))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let long = short.with_policy(single_limit_config(long_limit));
        let refused = long
            .try_acquire(RateLimitKind::Auth)
            .expect_err("wide policy cannot disregard discarded history");
        assert_eq!(refused.reason, RateLimitReason::HistoryUnavailable);
        assert_eq!(refused.retry_after, Duration::from_secs(19));

        let deadline = Instant::now() + Duration::from_secs(10);
        let refused = long
            .acquire_until(RateLimitKind::Auth, deadline)
            .await
            .expect_err("queue must expire before admission history becomes complete");
        assert_eq!(refused.reason, RateLimitReason::DeadlineElapsed);
        assert_eq!(refused.retry_after, Duration::from_secs(9));
        tokio::time::advance(Duration::from_secs(9)).await;
        assert!(long.try_acquire(RateLimitKind::Auth).is_ok());
        let refused = long
            .try_acquire(RateLimitKind::Auth)
            .expect_err("the surviving previous attempt still consumes capacity");
        assert_eq!(refused.reason, RateLimitReason::WindowFull);
        assert_eq!(refused.retry_after, Duration::from_secs(11));
    }
}
