// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Authentication cancellation and deadline contract against local HTTP fixtures.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use httpmock::{HttpMockRequest, HttpMockResponse, prelude::*};
use serde_json::json;
use tokio::sync::Notify;
use webull_client::{
    Client, Clock, Credentials, Endpoints, Error, RateLimit, RateLimitConfig, RateLimitKind,
    RateLimitReason, RateLimiter, Timestamp, TokenStatus,
};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(1_700_000_000)
            .unwrap_or_else(|error| panic!("fixture clock: {error}"))
    }
}

fn builder(server: &MockServer) -> webull_client::ClientBuilder {
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("fixture credentials: {error}"));
    let endpoints = Endpoints::custom(&server.base_url())
        .unwrap_or_else(|error| panic!("fixture endpoints: {error}"));
    Client::builder(credentials, endpoints).clock(FixedClock)
}

/// Holds a fixture reply until the test has observed and acted on the request.
/// The bounded real-time receive is a failure guard for the fixture only.
fn gated_response(
    body: serde_json::Value,
) -> (
    Arc<Notify>,
    mpsc::Sender<()>,
    impl Fn(&HttpMockRequest) -> HttpMockResponse,
) {
    let started = Arc::new(Notify::new());
    let responder_started = Arc::clone(&started);
    let (release, receiver) = mpsc::channel();
    let receiver = Mutex::new(receiver);
    let responder = move |_request: &HttpMockRequest| {
        responder_started.notify_one();
        receiver
            .lock()
            .unwrap_or_else(|error| panic!("fixture gate: {error}"))
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("fixture response not released: {error}"));
        HttpMockResponse::builder()
            .status(200)
            .header("content-type", "application/json")
            .body(body.to_string())
            .build()
    };
    (started, release, responder)
}

#[tokio::test]
async fn provider_invalidation_revokes_previous_authority() {
    let server = MockServer::start_async().await;
    let unsigned_config = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/openapi/config")
                .header_missing("x-access-token");
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let signed_config = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/openapi/config")
                .header("x-access-token", "11111111111111111111111111111111");
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create = server.mock_async(|when, then| {
        when.method(POST).path("/auth/tokens/create").body("{}");
        then.status(200).json_body(json!({
            "token": "11111111111111111111111111111111", "status": "NORMAL", "expires_at": 1_735_689_600_000_u64
        }));
    }).await;
    let invalidate = server.mock_async(|when, then| {
        when.method(POST).path("/auth/tokens/create").json_body(json!({"token":"11111111111111111111111111111111"}));
        then.status(200).json_body(json!({
            "token": "11111111111111111111111111111111", "status": "INVALID", "expires_at": 1_735_689_600_000_u64
        }));
    }).await;
    let client = builder(&server)
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
    assert!(client.authenticate().await.is_ok());
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));
    assert!(matches!(
        client.authenticate().await,
        Err(Error::TokenNotUsable {
            status: TokenStatus::Invalid
        })
    ));
    assert_eq!(client.token_status(), None);
    assert!(client.config().await.is_ok());
    assert_eq!(unsigned_config.calls_async().await, 2);
    signed_config.assert_async().await;
    create.assert_async().await;
    invalidate.assert_async().await;
}

#[tokio::test]
async fn clearing_after_config_refunds_queued_authentication_and_prevents_token_send() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create = server.mock_async(|when, then| {
        when.method(POST).path("/auth/tokens/create");
        then.status(200).json_body(json!({
            "token": "11111111111111111111111111111111", "status": "NORMAL", "expires_at": 1_735_689_600_000_u64
        }));
    }).await;
    let limit = RateLimit::new(1, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("fixture limit: {error}"));
    let limiter = RateLimiter::new(RateLimitConfig::default().with_auth(limit));
    let client = builder(&server)
        .rate_limiter(limiter.clone())
        .existing_access_token("11111111111111111111111111111111")
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
    let authentication = client.authenticate();
    tokio::pin!(authentication);
    tokio::select! {
        outcome = &mut authentication => panic!("authentication unexpectedly ended: {outcome:?}"),
        () = async {
            while config.calls_async().await == 0 {
                tokio::task::yield_now().await;
            }
            loop {
                if matches!(limiter.try_acquire(RateLimitKind::Auth), Err(error) if error.reason == RateLimitReason::QueueBusy) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        } => {}
    }
    client.clear_access_token();
    assert!(matches!(
        authentication.await,
        Err(Error::AuthenticationSuperseded { token: None, .. })
    ));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    assert_eq!(create.calls_async().await, 0);
}

#[tokio::test]
async fn clearing_during_nonce_preparation_prevents_token_request_commit() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create = server.mock_async(|when, then| {
        when.method(POST).path("/auth/tokens/create");
        then.status(200).json_body(json!({
            "token": "11111111111111111111111111111111", "status": "NORMAL", "expires_at": 1_735_689_600_000_u64
        }));
    }).await;
    let client_slot = Arc::new(Mutex::new(None::<Client>));
    let nonce_slot = Arc::clone(&client_slot);
    let calls = AtomicUsize::new(0);
    let client = builder(&server)
        .nonce_source(move || {
            let request = calls.fetch_add(1, Ordering::SeqCst);
            if request == 1 {
                let mut slot = nonce_slot
                    .lock()
                    .unwrap_or_else(|error| panic!("fixture slot: {error}"));
                let client = slot
                    .take()
                    .unwrap_or_else(|| panic!("fixture client missing"));
                client.clear_access_token();
            }
            Ok(format!("nonce-{request}"))
        })
        .existing_access_token("11111111111111111111111111111111")
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
    *client_slot
        .lock()
        .unwrap_or_else(|error| panic!("fixture slot: {error}")) = Some(client.clone());
    assert!(matches!(
        client.authenticate().await,
        Err(Error::AuthenticationSuperseded { token: None, .. })
    ));
    config.assert_async().await;
    assert_eq!(create.calls_async().await, 0);
}

#[tokio::test]
async fn clearing_installed_token_during_nonce_preparation_refuses_config_and_refunds() {
    let server = MockServer::start_async().await;
    let unsigned = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/openapi/config")
                .header_missing("x-access-token");
            then.status(200)
                .json_body(json!({"token_check_enabled":true}));
        })
        .await;
    let signed = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/openapi/config")
                .header("x-access-token", "11111111111111111111111111111111");
            then.status(200)
                .json_body(json!({"token_check_enabled":true}));
        })
        .await;
    let create = server.mock_async(|when, then| {
        when.method(POST).path("/auth/tokens/create");
        then.status(200).json_body(json!({"token":"11111111111111111111111111111111","status":"NORMAL","expires_at":1_735_689_600_000_u64}));
    }).await;
    let slot = Arc::new(Mutex::new(None::<Client>));
    let nonce_slot = Arc::clone(&slot);
    let calls = AtomicUsize::new(0);
    let limit = RateLimit::new(3, Duration::from_secs(60))
        .unwrap_or_else(|error| panic!("fixture rate: {error}"));
    let limiter = RateLimiter::new(RateLimitConfig::default().with_auth(limit));
    let client = builder(&server)
        .rate_limiter(limiter)
        .nonce_source(move || {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            if index == 2 {
                let client = nonce_slot
                    .lock()
                    .unwrap_or_else(|error| panic!("fixture slot: {error}"))
                    .take()
                    .unwrap_or_else(|| panic!("fixture client missing"));
                client.clear_access_token();
            }
            Ok(format!("nonce-{index}"))
        })
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
    *slot
        .lock()
        .unwrap_or_else(|error| panic!("fixture slot: {error}")) = Some(client.clone());
    assert!(client.authenticate().await.is_ok());
    assert!(matches!(
        client.config().await,
        Err(Error::AuthenticationSuperseded { token: None, .. })
    ));
    assert_eq!(signed.calls_async().await, 0);
    assert!(client.config().await.is_ok());
    assert_eq!(unsigned.calls_async().await, 2);
    create.assert_async().await;
}

#[tokio::test]
async fn delayed_verification_preserves_pending_token_without_installing_late_response() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/create");
            then.status(200).json_body(json!({
                "token": "11111111111111111111111111111111", "status": "PENDING", "expires_at": 1_735_689_600_000_u64
            }));
        })
        .await;
    let (started, release, responder) = gated_response(json!({
        "token": "11111111111111111111111111111111", "status": "NORMAL", "expires_at": 1_735_689_600_000_u64
    }));
    let check = server
        .mock_async(move |when, then| {
            when.method(POST).path("/auth/tokens/check");
            then.respond_with(responder);
        })
        .await;
    let client = builder(&server)
        .token_poll_interval(Duration::from_millis(10))
        .token_wait_timeout(Duration::from_secs(30))
        .request_timeout(Duration::from_secs(60))
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
    let authentication = client.authenticate();
    tokio::pin!(authentication);
    tokio::select! {
        outcome = &mut authentication => panic!("authentication unexpectedly ended: {outcome:?}"),
        () = started.notified() => {}
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(30)).await;
    let outcome = authentication.await;
    release
        .send(())
        .unwrap_or_else(|error| panic!("fixture release: {error}"));
    tokio::time::resume();
    assert!(matches!(outcome, Err(Error::TokenWaitTimeout { token, .. })
        if token.status() == &TokenStatus::Pending
            && token.expose_sensitive_token() == "11111111111111111111111111111111"));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
    check.assert_async().await;
}

#[tokio::test]
async fn verification_rejects_different_token_and_preserves_created_token() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/create");
            then.status(200).json_body(json!({
                "token": "11111111111111111111111111111111", "status": "PENDING", "expires_at": 1_735_689_600_000_u64
            }));
        })
        .await;
    let check = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/check");
            then.status(200).json_body(json!({
                "token": "22222222222222222222222222222222", "status": "NORMAL", "expires_at": 1_735_689_600_000_u64
            }));
        })
        .await;
    let client = builder(&server)
        .token_poll_interval(Duration::from_millis(10))
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
    let outcome = client.authenticate().await;
    assert!(
        matches!(outcome, Err(Error::TokenCheckFailed { token, source, .. })
        if token.expose_sensitive_token() == "11111111111111111111111111111111"
            && matches!(*source, Error::HttpDecode { status: 200, .. }))
    );
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
    check.assert_async().await;
}

#[tokio::test]
async fn clearing_during_authentication_prevents_late_install_and_overlapping_creation() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let (started, release, responder) = gated_response(json!({
        "token": "11111111111111111111111111111111", "status": "NORMAL", "expires_at": 1_735_689_600_000_u64
    }));
    let create = server
        .mock_async(move |when, then| {
            when.method(POST).path("/auth/tokens/create");
            then.respond_with(responder);
        })
        .await;
    let client = builder(&server)
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
    let authentication = client.authenticate();
    tokio::pin!(authentication);
    // Observe the create request at the fixture before clearing the token.
    tokio::select! {
        outcome = &mut authentication => panic!("authentication unexpectedly ended: {outcome:?}"),
        () = started.notified() => {}
    }
    let concurrent = client.authenticate().await;
    assert!(matches!(concurrent, Err(Error::AuthenticationInProgress)));
    client.clear_access_token();
    release
        .send(())
        .unwrap_or_else(|error| panic!("fixture release: {error}"));
    let outcome = authentication.await;
    assert!(
        matches!(outcome, Err(Error::AuthenticationSuperseded { token: Some(token), .. })
        if token.status() == &TokenStatus::Normal)
    );
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
}
