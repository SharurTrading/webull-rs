// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Public rate admission and provider cooldown contracts.

use std::time::Duration;

use webull_client::{
    Instant, RateLimit, RateLimitConfig, RateLimitKind, RateLimitReason, RateLimiter,
};

#[test]
fn market_streaming_subscription_admission_is_independent_of_data_queries() {
    let budget = RateLimit::new(1, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("fixture rate: {error}"));
    let config = RateLimitConfig::default()
        .with_market_data(budget)
        .with_market_streaming(budget);
    let limiter = RateLimiter::new(config);
    assert!(limiter.try_acquire(RateLimitKind::MarketData).is_ok());
    assert!(limiter.try_acquire(RateLimitKind::MarketData).is_err());
    assert!(limiter.try_acquire(RateLimitKind::MarketStreaming).is_ok());
    assert!(limiter.try_acquire(RateLimitKind::MarketStreaming).is_err());
}

fn limiter() -> RateLimiter {
    let limit = RateLimit::new(1, Duration::from_secs(10))
        .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
    RateLimiter::new(RateLimitConfig::new(limit, limit, limit, limit))
}

#[tokio::test(start_paused = true)]
async fn provider_cooldown_blocks_all_admissions_and_cannot_be_shortened() {
    let limiter = limiter();
    let clone = limiter.clone();
    limiter.apply_cooldown(Duration::from_secs(30));
    tokio::time::advance(Duration::from_secs(5)).await;
    clone.apply_cooldown(Duration::from_secs(1));

    for kind in [
        RateLimitKind::Auth,
        RateLimitKind::MarketData,
        RateLimitKind::MarketStreaming,
        RateLimitKind::OrderMutation,
        RateLimitKind::OrderQuery,
    ] {
        let error = clone
            .try_acquire(kind)
            .expect_err("provider cooldown must prevent a direct admission");
        assert_eq!(error.reason, RateLimitReason::ProviderCooldown);
        assert_eq!(error.retry_after, Duration::from_secs(25));
    }
    let error = clone
        .try_acquire_exit()
        .expect_err("exits also consume provider capacity");
    assert_eq!(error.reason, RateLimitReason::ProviderCooldown);

    let deadline = Instant::now() + Duration::from_secs(10);
    let error = clone
        .acquire_until(RateLimitKind::Auth, deadline)
        .await
        .expect_err("admission deadline must expire before the cooldown");
    assert_eq!(error.reason, RateLimitReason::DeadlineElapsed);
    assert_eq!(error.retry_after, Duration::from_secs(15));

    tokio::time::advance(Duration::from_secs(15)).await;
    assert!(clone.try_acquire(RateLimitKind::Auth).is_ok());
}

#[tokio::test(start_paused = true)]
async fn provider_cooldown_revokes_uncommitted_permit_without_consuming_capacity() {
    let limiter = limiter();
    let deadline = Instant::now() + Duration::from_secs(60);
    let permit = limiter
        .acquire_until(RateLimitKind::Auth, deadline)
        .await
        .unwrap_or_else(|error| panic!("fixture admission must succeed: {error}"));
    limiter.apply_cooldown(Duration::from_secs(1));

    let error = permit
        .commit()
        .expect_err("provider evidence arrived after admission; send must be refused");
    assert_eq!(error.reason, RateLimitReason::ProviderCooldown);

    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
}

#[tokio::test(start_paused = true)]
async fn cooldown_extends_existing_wait_and_preserves_rolling_window_evidence() {
    let limiter = limiter();
    assert!(limiter.try_acquire(RateLimitKind::Auth).is_ok());
    let deadline = Instant::now() + Duration::from_secs(60);
    let waiting = limiter.acquire_until(RateLimitKind::Auth, deadline);
    tokio::pin!(waiting);
    assert!(futures_util::poll!(waiting.as_mut()).is_pending());
    limiter.apply_cooldown(Duration::from_secs(3));
    let refused = limiter
        .try_acquire(RateLimitKind::Auth)
        .expect_err("the cooldown and rolling window are both active");
    assert_eq!(refused.retry_after, Duration::from_secs(10));
    tokio::time::advance(Duration::from_secs(1)).await;
    limiter.apply_cooldown(Duration::from_secs(20));
    tokio::time::advance(Duration::from_secs(9)).await;
    assert!(futures_util::poll!(waiting.as_mut()).is_pending());
    tokio::time::advance(Duration::from_secs(11)).await;
    let permit = waiting
        .await
        .unwrap_or_else(|error| panic!("queued request must be admitted: {error}"));
    assert!(permit.commit().is_ok());
    assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());
}

#[tokio::test(start_paused = true)]
async fn unrepresentable_provider_deadline_still_refuses_sends() {
    let limiter = limiter();
    limiter.apply_cooldown(Duration::MAX);
    let refused = limiter
        .try_acquire(RateLimitKind::Auth)
        .expect_err("large cooldown evidence must not be discarded");
    assert_eq!(refused.retry_after, Duration::MAX);
    let deadline = Instant::now() + Duration::from_secs(1);
    let refusal = limiter
        .acquire_until(RateLimitKind::Auth, deadline)
        .await
        .expect_err("admission cannot happen before the deadline");
    assert_eq!(refusal.reason, RateLimitReason::DeadlineElapsed);
    assert_eq!(
        refusal.retry_after,
        Duration::MAX.saturating_sub(Duration::from_secs(1))
    );
}
