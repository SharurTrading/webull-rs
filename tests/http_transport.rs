// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Public HTTP evidence and rate admission contract tests.

use std::time::Duration;

use httpmock::{
    Method::{GET, POST},
    MockServer,
};
use serde_json::json;
use webull_client::{Client, Credentials, DecodeFailure, Endpoints, Error};

fn fixture_client(server: &MockServer, response_limit: usize) -> Client {
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
    let endpoints = Endpoints::custom(&server.base_url())
        .unwrap_or_else(|error| panic!("fixture endpoint must build: {error}"));
    Client::builder(credentials, endpoints)
        .response_limit(response_limit)
        // These tests exercise HTTP response evidence, not wall-clock
        // signing/connect performance. The permit deadline includes local
        // preparation, so give actual socket traffic a generous bound.
        .admission_timeout(Duration::from_secs(5))
        .token_poll_interval(Duration::from_millis(1))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"))
}

#[tokio::test]
async fn response_error_code_and_request_identifier_are_untrusted_and_redacted() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(417)
                .header("x-request-id", "synthetic-echoed-request-id")
                .body(r#"{"error_code":"synthetic-echoed-code","message":"synthetic-echoed-message"}"#);
        })
        .await;
    let client = fixture_client(&server, 4096);
    let error = client.config().await.expect_err("HTTP error is required");
    assert_eq!(error.error_code(), Some("synthetic-echoed-code"));
    assert_eq!(error.request_id(), Some("synthetic-echoed-request-id"));
    assert!(matches!(&error, Error::Http { status: 417, .. }));
    let formatted = format!("{error} {error:?}");
    for secret in [
        "synthetic-echoed-code",
        "synthetic-echoed-request-id",
        "synthetic-echoed-message",
    ] {
        assert!(!formatted.contains(secret));
    }
    config.assert_async().await;
}

#[tokio::test]
async fn retry_after_applies_even_if_the_error_body_is_unreadable() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(429)
                .header("retry-after", "60")
                .header("x-request-id", "synthetic-echoed-request-id")
                .body("unreadable oversized error body");
        })
        .await;
    let client = fixture_client(&server, 8);
    let error = client.config().await.expect_err("HTTP error is required");
    assert!(matches!(
        &error,
        Error::HttpBodyUnreadable { status: 429, retry_after: Some(delay), .. }
            if *delay == Duration::from_secs(60)
    ));
    assert_eq!(error.request_id(), Some("synthetic-echoed-request-id"));
    assert!(!format!("{error:?}").contains("synthetic-echoed-request-id"));

    // Provider cooldown prevents another HTTP send. Advance the admission
    // deadline on controlled time rather than relying on a short real-time
    // deadline for the original socket request.
    tokio::time::pause();
    let next = client
        .clone()
        .config()
        .await
        .expect_err("admission must refuse");
    tokio::time::resume();
    assert!(matches!(
        next,
        Error::RateLimitExceeded { retry_after, .. }
            if retry_after > Duration::from_secs(50)
    ));
    config.assert_async().await;
}

#[tokio::test]
async fn successful_http_status_with_a_malformed_payload_retains_response_evidence() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .header("x-request-id", "synthetic-echoed-request-id")
                .header("retry-after", "3")
                .body("{}");
        })
        .await;
    let client = fixture_client(&server, 4096);
    let error = client.config().await.expect_err("decode error is required");
    assert!(matches!(
        &error,
        Error::HttpDecode {
            operation: "config",
            status: 200,
            retry_after: Some(delay),
            source,
            ..
        } if *delay == Duration::from_secs(3)
            && matches!(source.as_ref(), Error::Decode {
                operation: "config",
                failure: DecodeFailure::MissingField("token_check_enabled"),
            })
    ));
    assert_eq!(error.request_id(), Some("synthetic-echoed-request-id"));
    assert!(!format!("{error:?}").contains("synthetic-echoed-request-id"));
    config.assert_async().await;
}

#[tokio::test]
async fn config_refuses_unsupported_success_status_even_with_a_valid_payload() {
    for status in [202, 206] {
        let server = MockServer::start_async().await;
        let config = server
            .mock_async(|when, then| {
                when.method(GET).path("/openapi/config");
                then.status(status)
                    .header("x-request-id", "synthetic-id")
                    .json_body(json!({"token_check_enabled": false}));
            })
            .await;
        let client = fixture_client(&server, 4096);
        let error = client
            .config()
            .await
            .expect_err("unexpected success status must fail");
        assert!(
            matches!(&error, Error::Http { operation: "config", status: observed, .. } if *observed == status)
        );
        assert_eq!(error.request_id(), Some("synthetic-id"));
        config.assert_async().await;
    }
}

#[tokio::test]
async fn token_creation_and_verification_require_documented_http_success_status() {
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
            then.status(202).json_body(json!({
                "token": "33333333333333333333333333333333",
                "expires_at": 4_000_000_000_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;
    let client = fixture_client(&server, 4096);
    let error = client
        .authenticate()
        .await
        .expect_err("unexpected create status must fail");
    assert!(matches!(
        error,
        Error::Http {
            operation: "create_token",
            status: 202,
            ..
        }
    ));
    assert_eq!(client.token_status(), None);
    create.assert_async().await;
    create.delete_async().await;

    let create = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/create");
            then.status(200).json_body(json!({
                "token": "33333333333333333333333333333333",
                "expires_at": 4_000_000_000_000_u64,
                "status": "PENDING"
            }));
        })
        .await;
    let check = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/check");
            then.status(206).json_body(json!({
                "token": "33333333333333333333333333333333",
                "expires_at": 4_000_000_000_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;
    let error = client
        .authenticate()
        .await
        .expect_err("unexpected check status must fail");
    assert!(
        matches!(error, Error::TokenCheckFailed { token, source, .. }
        if token.expose_sensitive_token() == "33333333333333333333333333333333"
            && matches!(source.as_ref(), Error::Http { operation: "check_token", status: 206, .. }))
    );
    assert_eq!(client.token_status(), None);
    config.assert_calls_async(2).await;
    create.assert_async().await;
    check.assert_async().await;
}
