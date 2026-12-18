// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Public authentication contract tests against synthetic loopback fixtures.

use std::{
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use httpmock::prelude::*;
use serde_json::json;
use webull_client::{
    Authentication, Client, Clock, Credentials, Decimal, DecodeFailure, Endpoints, Error,
    MAX_EXIT_RESERVE, RateLimit, RateLimitConfig, RateLimitKind, RateLimiter, Timestamp,
    TokenStatus, ValidationError,
};

struct FixedClock(Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

fn fixture_clock() -> FixedClock {
    let timestamp = Timestamp::from_second(1_700_000_000)
        .unwrap_or_else(|error| panic!("fixture timestamp must be valid: {error}"));
    FixedClock(timestamp)
}

#[derive(Clone)]
struct MutableClock {
    seconds: Arc<AtomicI64>,
}

impl MutableClock {
    fn new(timestamp: Timestamp) -> Self {
        Self {
            seconds: Arc::new(AtomicI64::new(timestamp.as_second())),
        }
    }

    fn set(&self, timestamp: Timestamp) {
        self.seconds.store(timestamp.as_second(), Ordering::SeqCst);
    }
}

impl Clock for MutableClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.seconds.load(Ordering::SeqCst))
            .unwrap_or_else(|error| panic!("fixture timestamp must be valid: {error}"))
    }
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
    expect_signed_headers_with_token(when, access_token.then_some("synthetic-token"))
}

fn expect_signed_headers_with_token(
    when: httpmock::When,
    access_token: Option<&str>,
) -> httpmock::When {
    expect_signed_headers_at(when, "2023-11-14T22:13:20Z", access_token)
}

fn expect_signed_headers_at(
    when: httpmock::When,
    timestamp: &str,
    access_token: Option<&str>,
) -> httpmock::When {
    let when = when
        .header("x-app-key", "synthetic-key")
        .header("x-timestamp", timestamp)
        .header("x-signature-algorithm", "HMAC-SHA256")
        .header("x-signature-version", "1.0")
        .header("x-signature-nonce", "fixed-nonce-123")
        .header("x-version", "v3")
        .header_exists("x-signature");
    if let Some(token) = access_token {
        when.header("x-access-token", token)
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
async fn authenticate_refuses_expired_normal_token_without_installing_it() {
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
            when.header("content-type", "application/json").body("{}");
            then.status(200).json_body(json!({
                "token": "synthetic-token",
                "expires_at": 1_699_999_999_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;

    let client = fixture_client(&server);
    let error = client
        .authenticate()
        .await
        .err()
        .unwrap_or_else(|| panic!("expired NORMAL token must be refused"));
    let expected_expiry = Timestamp::from_millisecond(1_699_999_999_000)
        .unwrap_or_else(|error| panic!("fixture expiry must be valid: {error}"));
    assert!(matches!(
        error,
        Error::TokenExpired {
            status: TokenStatus::Normal,
            expires_at,
            now,
        } if expires_at == expected_expiry && now == fixture_clock().now()
    ));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
}

#[tokio::test]
async fn authenticate_does_not_install_a_provider_token_that_cannot_be_sent() {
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
            when.header("content-type", "application/json").body("{}");
            then.status(200).json_body(json!({
                "token": "cannot be a header",
                "expires_at": 1_735_689_600_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;

    let client = fixture_client(&server);
    let error = client
        .authenticate()
        .await
        .err()
        .unwrap_or_else(|| panic!("unsendable provider token must be refused"));
    assert!(matches!(
        error,
        Error::Decode {
            operation: "create_token",
            failure: DecodeFailure::InvalidField("token"),
        }
    ));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
}

#[tokio::test]
async fn authenticate_refreshes_an_expired_installed_token_without_sending_it() {
    let server = MockServer::start_async().await;
    let fixture_timestamp = "2023-11-14T22:13:20Z";
    let advanced_timestamp = "2025-01-01T00:00:01Z";
    let config_before_expiry = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers_at(
                when.method(GET).path("/openapi/config"),
                fixture_timestamp,
                None,
            );
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create_first = server
        .mock_async(|when, then| {
            let when = expect_signed_headers_at(
                when.method(POST).path("/auth/tokens/create"),
                fixture_timestamp,
                None,
            );
            when.header("content-type", "application/json").body("{}");
            then.status(200).json_body(json!({
                "token": "first-token",
                "expires_at": 1_735_689_600_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;
    let config_after_expiry = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers_at(
                when.method(GET).path("/openapi/config"),
                advanced_timestamp,
                None,
            );
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create_second = server
        .mock_async(|when, then| {
            let when = expect_signed_headers_at(
                when.method(POST).path("/auth/tokens/create"),
                advanced_timestamp,
                None,
            );
            when.header("content-type", "application/json").body("{}");
            then.status(200).json_body(json!({
                "token": "second-token",
                "expires_at": 1_767_225_600_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;

    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let endpoints = Endpoints::custom(&server.base_url())
        .unwrap_or_else(|error| panic!("fixture URL must be valid: {error}"));
    let clock = MutableClock::new(fixture_clock().now());
    let client = Client::builder(credentials)
        .endpoints(endpoints)
        .clock(clock.clone())
        .nonce_source(|| Ok("fixed-nonce-123".to_owned()))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));

    let first = client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("first authentication must succeed: {error}"));
    let first_expiry = Timestamp::from_millisecond(1_735_689_600_000)
        .unwrap_or_else(|error| panic!("fixture expiry must be valid: {error}"));
    assert_eq!(
        first.token().map(webull_client::AccessToken::expires_at),
        Some(first_expiry)
    );

    clock.set(
        Timestamp::from_second(1_735_689_601)
            .unwrap_or_else(|error| panic!("advanced clock must be valid: {error}")),
    );
    let second = client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("re-authentication after expiry must succeed: {error}"));
    let second_expiry = Timestamp::from_millisecond(1_767_225_600_000)
        .unwrap_or_else(|error| panic!("fixture expiry must be valid: {error}"));
    assert_eq!(
        second.token().map(webull_client::AccessToken::expires_at),
        Some(second_expiry)
    );
    assert_eq!(
        second.token().map(|token| token.status().clone()),
        Some(TokenStatus::Normal)
    );
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));
    assert_eq!(config_before_expiry.calls_async().await, 1);
    assert_eq!(create_first.calls_async().await, 1);
    assert_eq!(config_after_expiry.calls_async().await, 1);
    assert_eq!(create_second.calls_async().await, 1);
}

#[tokio::test]
async fn signed_request_refuses_an_installed_token_after_expiry_without_sending() {
    let server = MockServer::start_async().await;
    let config_unauthenticated = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers(when.method(GET).path("/openapi/config"), false);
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
                "status": "NORMAL"
            }));
        })
        .await;
    let config_authenticated = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers(when.method(GET).path("/openapi/config"), true);
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;

    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let endpoints = Endpoints::custom(&server.base_url())
        .unwrap_or_else(|error| panic!("fixture URL must be valid: {error}"));
    let clock = MutableClock::new(fixture_clock().now());
    let client = Client::builder(credentials)
        .endpoints(endpoints)
        .clock(clock.clone())
        .nonce_source(|| Ok("fixed-nonce-123".to_owned()))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture authentication must succeed: {error}"));
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));

    let expiry = Timestamp::from_millisecond(1_735_689_600_000)
        .unwrap_or_else(|error| panic!("fixture expiry must be valid: {error}"));
    clock.set(expiry);
    let error = client
        .config()
        .await
        .err()
        .unwrap_or_else(|| panic!("expired installed token must be refused"));
    assert!(matches!(
        error,
        Error::TokenExpired {
            status: TokenStatus::Normal,
            expires_at,
            now,
        } if expires_at == expiry && now == expiry
    ));
    assert_eq!(config_authenticated.calls_async().await, 0);
    assert_eq!(config_unauthenticated.calls_async().await, 1);
    config_unauthenticated.assert_async().await;
    create.assert_async().await;
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));
}

#[tokio::test]
async fn clear_access_token_removes_installed_token_and_pending_hint() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers(when.method(GET).path("/openapi/config"), false);
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let config_authenticated = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers_with_token(
                when.method(GET).path("/openapi/config"),
                Some("existing-token"),
            );
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create_with_hint = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/create"), false);
            when.header("content-type", "application/json")
                .body(r#"{"token":"existing-token"}"#);
            then.status(200).json_body(json!({
                "token": "existing-token",
                "expires_at": 1_735_689_600_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;
    let create_without_hint = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/create"), false);
            when.header("content-type", "application/json").body("{}");
            then.status(200).json_body(json!({
                "token": "new-token",
                "expires_at": 1_735_689_600_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;

    let client = fixture_client_builder(&server)
        .existing_access_token("existing-token")
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture authentication must succeed: {error}"));
    client
        .config()
        .await
        .unwrap_or_else(|error| panic!("authenticated config read must succeed: {error}"));
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));

    client.clear_access_token();
    assert_eq!(client.token_status(), None);
    client
        .config()
        .await
        .unwrap_or_else(|error| panic!("cleared client config read must succeed: {error}"));

    client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("second authentication must succeed: {error}"));
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));
    assert_eq!(config.calls_async().await, 3);
    assert_eq!(config_authenticated.calls_async().await, 1);
    assert_eq!(create_with_hint.calls_async().await, 1);
    assert_eq!(create_without_hint.calls_async().await, 1);
}

#[tokio::test]
async fn invalid_nonce_is_rejected_as_validation_before_any_request_is_sent() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let endpoints = Endpoints::custom(&server.base_url())
        .unwrap_or_else(|error| panic!("fixture URL must be valid: {error}"));
    let client = Client::builder(credentials)
        .endpoints(endpoints)
        .clock(fixture_clock())
        .nonce_source(|| Ok(String::new()))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    let error = client
        .config()
        .await
        .err()
        .unwrap_or_else(|| panic!("invalid nonce must be refused"));
    assert!(matches!(error, Error::Validation(ValidationError::Nonce)));
    assert_eq!(config.calls_async().await, 0);
}

#[tokio::test]
async fn unreadable_error_body_retains_http_status_request_id_and_retry_after() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(417)
                .header("x-request-id", "request-123")
                .header("retry-after", "120")
                .body("oversized-error-body");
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
        .unwrap_or_else(|| panic!("unreadable error body must fail"));
    assert!(matches!(
        &error,
        Error::HttpBodyUnreadable {
            operation: "config",
            status: 417,
            request_id: Some(request_id),
            retry_after: Some(retry_after),
            body_error,
            ..
        } if request_id == "request-123"
            && *retry_after == Duration::from_secs(120)
            && matches!(
                body_error.as_ref(),
                Error::ResponseTooLarge {
                    operation: "config",
                    limit: 8
                }
            )
    ));
    assert!(!format!("{error:?}").contains("oversized-error-body"));
    config.assert_async().await;
}

#[tokio::test]
async fn http_error_retains_status_code_request_id_and_redacts_message() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(417)
                .header("x-request-id", "request-123")
                .header("retry-after", "120")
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
            retry_after: Some(retry_after),
            ..
        } if code == "VERIFY_FAILURE_EXCEED_LIMIT"
            && request_id == "request-123"
            && *retry_after == Duration::from_secs(120)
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
    match error {
        Error::HttpBodyUnreadable {
            operation: "config",
            status: 200,
            body_error,
            ..
        } => {
            assert!(matches!(
                *body_error,
                Error::ResponseTooLarge {
                    operation: "config",
                    limit: 8
                }
            ));
        }
        other => panic!("oversized response must retain status and read failure: {other:?}"),
    }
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

    for token in ["", "existing token", "t\u{00f6}ken"] {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
        assert!(
            Client::builder(credentials)
                .existing_access_token(token)
                .build()
                .is_err(),
            "token {token:?} must be rejected"
        );
    }
}

#[test]
fn public_decimal_type_parses_wire_text_exactly() {
    let price = Decimal::from_str_exact("123.4500")
        .unwrap_or_else(|error| panic!("fixture decimal must parse: {error}"));
    assert_eq!(price.to_string(), "123.4500");
    assert!(
        Decimal::from_str_exact("1.234567890123456789012345678901").is_err(),
        "a wire decimal outside the exact range must be rejected, not rounded"
    );
}
