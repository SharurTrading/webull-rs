// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Authentication authority is installed only from an unambiguous response.

use httpmock::prelude::*;
use webull_client::{Client, Credentials, DecodeFailure, Endpoints, Error};

fn fixture_client(server: &MockServer) -> Client {
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let endpoints = Endpoints::custom(&server.base_url())
        .unwrap_or_else(|error| panic!("fixture endpoint must build: {error}"));
    Client::builder(credentials, endpoints)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"))
}

#[tokio::test]
async fn malformed_provider_token_never_becomes_installed_authority() {
    for invalid in [
        "0123012301230123012301230123012",
        "012301230123012301230123012301230",
        "0123012301230123012301230123012g",
    ] {
        let server = MockServer::start_async().await;
        let config = server
            .mock_async(|when, then| {
                when.method(GET).path("/openapi/config");
                then.status(200).body(r#"{"token_check_enabled":true}"#);
            })
            .await;
        let create = server
            .mock_async(|when, then| {
                when.method(POST).path("/auth/tokens/create");
                then.status(200).json_body(serde_json::json!({
                    "token": invalid, "expires_at": 4_102_444_800_000_u64, "status": "NORMAL"
                }));
            })
            .await;
        let client = fixture_client(&server);
        assert!(matches!(
            client.authenticate().await,
            Err(Error::HttpDecode { status: 200, source, .. }) if matches!(
                source.as_ref(), Error::Decode { failure: DecodeFailure::InvalidField("token"), .. }
            )
        ));
        assert_eq!(client.token_status(), None);
        config.assert_async().await;
        create.assert_async().await;
    }
}

#[tokio::test]
async fn conflicting_configuration_cannot_authorize_signing_only_or_token_creation() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .body(r#"{"token_check_enabled":true,"token_check_enabled":false}"#);
        })
        .await;
    let create = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/create");
            then.status(500);
        })
        .await;
    let client = fixture_client(&server);
    assert!(matches!(
        client.authenticate().await,
        Err(Error::HttpDecode { status: 200, source, .. }) if matches!(
            source.as_ref(), Error::Decode { failure: DecodeFailure::InvalidField("token_check_enabled"), .. }
        )
    ));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    assert_eq!(create.calls_async().await, 0);
}

#[tokio::test]
async fn conflicting_token_status_cannot_install_a_token() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200).body(r#"{"token_check_enabled":true}"#);
        })
        .await;
    let create = server.mock_async(|when, then| {
        when.method(POST).path("/auth/tokens/create");
        then.status(200).body(r#"{"token":"01230123012301230123012301230123","expires_at":4102444800000,"status":"INVALID","status":"NORMAL"}"#);
    }).await;
    let check = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/check");
            then.status(500);
        })
        .await;
    let client = fixture_client(&server);
    assert!(matches!(
        client.authenticate().await,
        Err(Error::HttpDecode { status: 200, source, .. }) if matches!(
            source.as_ref(), Error::Decode { failure: DecodeFailure::InvalidField("status"), .. }
        )
    ));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
    assert_eq!(check.calls_async().await, 0);
}

#[tokio::test]
async fn escaped_token_text_installs_only_valid_authority_and_errors_redact_echoes() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200).body(r#"{"token_check_enabled":true}"#);
        })
        .await;
    let create = server.mock_async(|when, then| {
        when.method(POST).path("/auth/tokens/create");
        then.status(200).body(r#"{"token":"\u00311111111111111111111111111111111","expires_at":4102444800000,"status":"NORMAL"}"#);
    }).await;
    let client = fixture_client(&server);
    let result = client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("escaped fixture: {error}"));
    assert_eq!(
        result
            .token()
            .map(webull_client::AccessToken::expose_sensitive_token),
        Some("11111111111111111111111111111111")
    );
    assert!(!format!("{result:?}").contains("11111111111111111111111111111111"));
    create.assert_async().await;
    create.delete_async().await;
    client.clear_access_token();
    let malformed = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/create");
            then.status(200).body(
                r#"{"token":"synthetic\u002dsecret","expires_at":4102444800000,"status":"NORMAL"}"#,
            );
        })
        .await;
    let error = client
        .authenticate()
        .await
        .expect_err("escaped credential echo is not a token");
    assert!(matches!(&error, Error::HttpDecode { .. }));
    assert!(!format!("{error} {error:?}").contains("synthetic-secret"));
    assert_eq!(client.token_status(), None);
    malformed.assert_async().await;
    assert_eq!(config.calls_async().await, 2);
}
