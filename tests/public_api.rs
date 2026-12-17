// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Public authentication contract tests against synthetic loopback fixtures.

use std::time::Duration;

use httpmock::prelude::*;
use serde_json::json;
use webull_client::{
    Authentication, Client, Clock, Credentials, Endpoints, Error, MAX_EXIT_RESERVE, RateLimit,
    RateLimitConfig, RateLimitKind, RateLimiter, TokenStatus,
};

struct FixedClock(jiff::Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> jiff::Timestamp {
        self.0
    }
}

fn fixture_clock() -> FixedClock {
    let timestamp = jiff::Timestamp::from_second(1_700_000_000)
        .unwrap_or_else(|error| panic!("fixture timestamp must be valid: {error}"));
    FixedClock(timestamp)
}

fn fixture_client(server: &MockServer) -> Client {
    fixture_client_builder(server)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"))
}

fn fixture_client_builder(server: &MockServer) -> webull_client::ClientBuilder {
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let endpoints = Endpoints::custom(&server.base_url())
        .unwrap_or_else(|error| panic!("fixture URL must be valid: {error}"));
    Client::builder(credentials)
        .endpoints(endpoints)
        .clock(fixture_clock())
        .nonce_source(|| Ok("fixed-nonce-123".to_owned()))
}

fn expect_signed_headers(when: httpmock::When, access_token: bool) -> httpmock::When {
    let when = when
        .header("x-app-key", "synthetic-key")
        .header("x-timestamp", "2023-11-14T22:13:20Z")
        .header("x-signature-algorithm", "HMAC-SHA256")
        .header("x-signature-version", "1.0")
        .header("x-signature-nonce", "fixed-nonce-123")
        .header("x-version", "v3")
        .header_exists("x-signature");
    if access_token {
        when.header("x-access-token", "synthetic-token")
    } else {
        when.header_missing("x-access-token")
    }
}

#[tokio::test]
async fn authenticate_runs_config_create_and_check_then_installs_token() {
    let server = MockServer::start_async().await;
    let config_initial = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers(when.method(GET).path("/openapi/config"), false);
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let config_authenticated = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers(when.method(GET).path("/openapi/config"), true);
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/create"), false);
            when.header("content-type", "application/json").body("{}");
            then.status(200).json_body(json!({
                "token": "synthetic-token",
                "expires_at": 1_735_689_600_000_u64,
                "status": "PENDING"
            }));
        })
        .await;
    let check = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/check"), false);
            when.header("content-type", "application/json")
                .json_body(json!({"token": "synthetic-token"}));
            then.status(200).json_body(json!({
                "token": "synthetic-token",
                "expires_at": 1_735_689_600_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;

    let client = fixture_client_builder(&server)
        .token_poll_interval(Duration::from_millis(1))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    let authentication = client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture authentication must succeed: {error}"));
    let token = authentication
        .token()
        .unwrap_or_else(|| panic!("fixture authentication must install a token"));
    assert_eq!(token.status(), &TokenStatus::Normal);
    assert!(token.is_usable_at(fixture_clock().now()));
    assert_eq!(token.expires_at().as_millisecond(), 1_735_689_600_000_i64);
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));

    client
        .config()
        .await
        .unwrap_or_else(|error| panic!("authenticated config read must succeed: {error}"));

    config_initial.assert_async().await;
    config_authenticated.assert_async().await;
    create.assert_async().await;
    check.assert_async().await;
}

#[tokio::test]
async fn authenticate_reuses_existing_token_without_checking_pending() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers(when.method(GET).path("/openapi/config"), false);
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/create"), false);
            when.header("content-type", "application/json")
                .json_body(json!({"token": "existing-token"}));
            then.status(200).json_body(json!({
                "token": "existing-token",
                "expires": "1735689600000",
                "status": "NORMAL"
            }));
        })
        .await;

    let client = fixture_client_builder(&server)
        .existing_access_token("existing-token")
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    let authentication = client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture authentication must succeed: {error}"));
    let token = authentication
        .token()
        .unwrap_or_else(|| panic!("fixture authentication must install a token"));
    assert_eq!(token.status(), &TokenStatus::Normal);
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));

    config.assert_async().await;
    create.assert_async().await;
}

#[tokio::test]
async fn authenticate_skips_token_when_token_checking_is_disabled() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers(when.method(GET).path("/openapi/config"), false);
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;

    let client = fixture_client(&server);
    let authentication = client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture authentication must succeed: {error}"));
    assert!(matches!(authentication, Authentication::TokenNotRequired));
    assert!(authentication.token().is_none());
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
}

#[tokio::test]
async fn authenticate_reports_unusable_invalid_token_without_polling() {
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
                "token": "synthetic-token",
                "expires_at": 1_735_689_600_000_u64,
                "status": "INVALID"
            }));
        })
        .await;

    let client = fixture_client(&server);
    let error = client
        .authenticate()
        .await
        .err()
        .unwrap_or_else(|| panic!("invalid token must be refused"));
    assert!(matches!(
        error,
        Error::TokenNotUsable {
            status: TokenStatus::Invalid
        }
    ));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
}

#[tokio::test]
async fn authenticate_times_out_while_token_remains_pending() {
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
                "token": "synthetic-token",
                "expires_at": 1_735_689_600_000_u64,
                "status": "PENDING"
            }));
        })
        .await;
    let check = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/check");
            then.status(200).json_body(json!({
                "token": "synthetic-token",
                "expires_at": 1_735_689_600_000_u64,
                "status": "PENDING"
            }));
        })
        .await;

    let client = fixture_client_builder(&server)
        .token_poll_interval(Duration::from_millis(1))
        .token_wait_timeout(Duration::from_millis(5))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    let error = client
        .authenticate()
        .await
        .err()
        .unwrap_or_else(|| panic!("pending token must time out"));
    assert!(matches!(
        error,
        Error::TokenWaitTimeout {
            last_status: TokenStatus::Pending,
            ..
        }
    ));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
    assert!(check.calls_async().await >= 1);
}

#[tokio::test]
async fn http_error_retains_status_code_request_id_and_redacts_message() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(417)
                .header("x-request-id", "request-123")
                .json_body(json!({
                    "error_code": "VERIFY_FAILURE_EXCEED_LIMIT",
                    "message": "sensitive provider detail"
                }));
        })
        .await;

    let client = fixture_client(&server);
    let error = client
        .config()
        .await
        .err()
        .unwrap_or_else(|| panic!("provider error must fail"));
    assert!(matches!(
        &error,
        Error::Http {
            operation: "config",
            status: 417,
            error_code: Some(code),
            request_id: Some(request_id),
            ..
        } if code == "VERIFY_FAILURE_EXCEED_LIMIT" && request_id == "request-123"
    ));
    assert_eq!(error.error_code(), Some("VERIFY_FAILURE_EXCEED_LIMIT"));
    assert!(!format!("{error} {error:?}").contains("sensitive provider detail"));
    config.assert_async().await;
}

#[tokio::test]
async fn config_response_over_configured_limit_is_refused() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": true, "padding": "xxxxxxxxxxxxxxxx"}));
        })
        .await;

    let client = fixture_client_builder(&server)
        .response_limit(8)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    let error = client
        .config()
        .await
        .err()
        .unwrap_or_else(|| panic!("oversized response must fail"));
    assert!(matches!(
        error,
        Error::ResponseTooLarge {
            operation: "config",
            limit: 8
        }
    ));
    config.assert_async().await;
}

#[tokio::test]
async fn config_decode_requires_the_token_check_flag() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200).json_body(json!({"other": true}));
        })
        .await;

    let client = fixture_client(&server);
    let error = client
        .config()
        .await
        .err()
        .unwrap_or_else(|| panic!("missing flag must fail decoding"));
    assert!(matches!(
        error,
        Error::Decode {
            operation: "config",
            ..
        }
    ));
    config.assert_async().await;
}

#[tokio::test]
async fn signed_request_consumes_auth_rate_limit_budget() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;
    let auth_limit = RateLimit::new(1, Duration::from_secs(30))
        .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
    let limiter = RateLimiter::new(RateLimitConfig::default().with_auth(auth_limit));

    let client = fixture_client_builder(&server)
        .rate_limiter(limiter.clone())
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    client
        .config()
        .await
        .unwrap_or_else(|error| panic!("fixture config read must succeed: {error}"));

    let refused = limiter
        .try_acquire(RateLimitKind::Auth)
        .err()
        .unwrap_or_else(|| panic!("signed request must have consumed the auth budget"));
    assert_eq!(refused.kind, RateLimitKind::Auth);
    assert!(refused.retry_after > Duration::ZERO);
    assert!(refused.retry_after <= Duration::from_secs(30));
    config.assert_async().await;
}

#[test]
fn client_updates_and_validates_shared_exit_reserve() {
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let limiter = RateLimiter::default();
    let client = Client::builder(credentials)
        .rate_limiter(limiter.clone())
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));

    client
        .set_exit_reserve(MAX_EXIT_RESERVE)
        .unwrap_or_else(|error| panic!("maximum reserve must be accepted: {error}"));
    assert_eq!(limiter.config().exit_reserve(), MAX_EXIT_RESERVE);
    assert!(client.set_exit_reserve(MAX_EXIT_RESERVE + 1).is_err());
    assert_eq!(limiter.config().exit_reserve(), MAX_EXIT_RESERVE);
    client
        .set_exit_reserve(0)
        .unwrap_or_else(|error| panic!("releasing the reserve must succeed: {error}"));
    assert_eq!(limiter.config().exit_reserve(), 0);
}

#[tokio::test]
async fn builder_rejects_zero_limits_and_invalid_existing_tokens() {
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    assert!(
        Client::builder(credentials)
            .request_timeout(Duration::ZERO)
            .build()
            .is_err()
    );

    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    assert!(
        Client::builder(credentials)
            .response_limit(0)
            .build()
            .is_err()
    );

    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    assert!(
        Client::builder(credentials)
            .token_poll_interval(Duration::ZERO)
            .build()
            .is_err()
    );

    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    assert!(
        Client::builder(credentials)
            .token_wait_timeout(Duration::ZERO)
            .build()
            .is_err()
    );

    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    assert!(
        Client::builder(credentials)
            .existing_access_token(" padded ")
            .build()
            .is_err()
    );
}
