// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Public authentication contract tests against synthetic loopback fixtures.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use httpmock::prelude::*;
use serde_json::json;
use webull_client::{
    Authentication, Client, Clock, ConfigurationError, Credentials, DEFAULT_MAX_EXIT_RESERVE,
    Decimal, DecodeFailure, Endpoints, Environment, Error, Instant, RateLimit, RateLimitConfig,
    RateLimitKind, RateLimitReason, RateLimiter, RatePermit, Region, Timestamp, TokenStatus,
    ValidationError,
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
    Client::builder(credentials, endpoints)
        .clock(fixture_clock())
        .nonce_source(|| Ok("fixed-nonce-123".to_owned()))
}

fn remote_endpoints() -> Endpoints {
    Endpoints::custom("https://example.test/")
        .unwrap_or_else(|error| panic!("fixture endpoint must be valid: {error}"))
}

fn built_in_endpoints(region: Region, environment: Environment) -> Endpoints {
    Endpoints::new(region, environment)
        .unwrap_or_else(|error| panic!("built-in endpoint must be valid: {error}"))
}

fn us_production_rate_config() -> RateLimitConfig {
    RateLimitConfig::for_region(Region::Us, Environment::Production)
}

fn synthetic_credentials() -> Credentials {
    Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"))
}

fn auth_limiter(max_requests: usize, window: Duration) -> RateLimiter {
    let limit = RateLimit::new(max_requests, window)
        .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
    RateLimiter::new(RateLimitConfig::default().with_auth(limit))
}

fn assert_configuration_error(
    builder: webull_client::ClientBuilder,
    expected: ConfigurationError,
    context: &str,
) {
    let error = builder
        .build()
        .err()
        .unwrap_or_else(|| panic!("{context} must be rejected"));
    assert!(
        matches!(&error, Error::Configuration(observed) if *observed == expected),
        "{context}: expected {expected:?}, got {error:?}"
    );
}

fn expect_signed_headers(when: httpmock::When, access_token: bool) -> httpmock::When {
    expect_signed_headers_with_token(
        when,
        access_token.then_some("01230123012301230123012301230123"),
    )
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

#[test]
fn token_status_normal_predicate_checks_the_provider_status_only() {
    assert!(TokenStatus::Normal.is_normal());
    assert!(!TokenStatus::Pending.is_normal());
    assert!(!TokenStatus::Invalid.is_normal());
    assert!(!TokenStatus::Expired.is_normal());
    assert!(!TokenStatus::Unknown("FUTURE_STATE".to_owned().into()).is_normal());
}

#[test]
fn client_endpoints_expose_explicit_region_and_environment_metadata() {
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let endpoints = Endpoints::new(Region::Eu, Environment::Test)
        .unwrap_or_else(|error| panic!("documented endpoint must build: {error}"));
    let client = Client::builder(credentials, endpoints)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    assert_eq!(client.endpoints().region(), Some(Region::Eu));
    assert_eq!(client.endpoints().environment(), Some(Environment::Test));
    assert_eq!(
        client.endpoints().api_base(),
        "https://eu-api.uat.webullbroker.com/"
    );

    let region = Region::from_id("AU").unwrap_or_else(|| panic!("AU id must parse"));
    assert_eq!(region, Region::Au);
    assert_eq!(region.as_str(), "au");
    assert_eq!(Region::from_id("zz"), None);

    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let custom = Endpoints::custom("https://example.test/")
        .unwrap_or_else(|error| panic!("fixture endpoint must be valid: {error}"));
    let custom_client = Client::builder(credentials, custom)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    assert_eq!(custom_client.endpoints().region(), None);
    assert_eq!(custom_client.endpoints().environment(), None);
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
                "token": "01230123012301230123012301230123",
                "expires_at": 1_735_689_600_000_u64,
                "status": "PENDING"
            }));
        })
        .await;
    let check = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/check"), false);
            when.header("content-type", "application/json")
                .json_body(json!({"token": "01230123012301230123012301230123"}));
            then.status(200).json_body(json!({
                "token": "01230123012301230123012301230123",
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
                .json_body(json!({"token": "12341234123412341234123412341234"}));
            then.status(200).json_body(json!({
                "token": "12341234123412341234123412341234",
                "expires": "1735689600000",
                "status": "NORMAL"
            }));
        })
        .await;

    let client = fixture_client_builder(&server)
        .existing_access_token("12341234123412341234123412341234")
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
                "token": "01230123012301230123012301230123",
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
                "token": "01230123012301230123012301230123",
                "expires_at": 1_735_689_600_000_u64,
                "status": "PENDING"
            }));
        })
        .await;
    let check = server
        .mock_async(|when, then| {
            when.method(POST).path("/auth/tokens/check");
            then.status(200).json_body(json!({
                "token": "01230123012301230123012301230123",
                "expires_at": 1_735_689_600_000_u64,
                "status": "PENDING"
            }));
        })
        .await;

    // Let the synthetic venue observe a check before pausing Tokio time.
    // Advance the verification deadline explicitly while the HTTP request
    // timeout remains in the future.
    let wait_timeout = Duration::from_secs(60);
    let limiter = auth_limiter(100, Duration::from_secs(30));
    let client = fixture_client_builder(&server)
        .rate_limiter(limiter)
        .request_timeout(Duration::from_secs(120))
        .token_poll_interval(Duration::from_millis(1))
        .token_wait_timeout(wait_timeout)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    let authentication = client.authenticate();
    tokio::pin!(authentication);
    tokio::select! {
        outcome = &mut authentication => panic!("authentication ended before a check: {outcome:?}"),
        () = async {
            while check.calls_async().await == 0 {
                tokio::task::yield_now().await;
            }
        } => {}
    }
    tokio::time::pause();
    tokio::time::advance(wait_timeout).await;
    let error = authentication
        .await
        .err()
        .unwrap_or_else(|| panic!("pending token must time out"));
    tokio::time::resume();
    assert!(matches!(
        &error,
        Error::TokenWaitTimeout {
            timeout,
            last_status: TokenStatus::Pending,
            token,
            ..
        } if *timeout == wait_timeout
            && token.status() == &TokenStatus::Pending
            && token.expose_sensitive_token() == "01230123012301230123012301230123"
    ));
    assert!(!format!("{error}").contains("01230123012301230123012301230123"));
    assert!(!format!("{error:?}").contains("01230123012301230123012301230123"));
    assert_eq!(client.token_status(), None);
    config.assert_async().await;
    create.assert_async().await;
    assert!(check.calls_async().await >= 1);
}

#[tokio::test]
async fn token_check_failure_returns_created_token_and_allows_reuse_on_retry() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            let _ = expect_signed_headers(when.method(GET).path("/openapi/config"), false);
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create_pending = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/create"), false);
            when.header("content-type", "application/json").body("{}");
            then.status(200).json_body(json!({
                "token": "23452345234523452345234523452345",
                "expires_at": 1_735_689_600_000_u64,
                "status": "PENDING"
            }));
        })
        .await;
    let check_failure = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/check"), false);
            when.header("content-type", "application/json")
                .json_body(json!({"token": "23452345234523452345234523452345"}));
            then.status(500)
                .header("x-request-id", "check-request-123")
                .json_body(json!({
                    "error_code": "CHECK_FAILED",
                    "message": "synthetic check failure"
                }));
        })
        .await;
    let create_reused = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/create"), false);
            when.header("content-type", "application/json")
                .json_body(json!({"token": "23452345234523452345234523452345"}));
            then.status(200).json_body(json!({
                "token": "23452345234523452345234523452345",
                "expires_at": 1_735_689_600_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;

    let client = fixture_client_builder(&server)
        .token_poll_interval(Duration::from_millis(1))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    let error = client
        .authenticate()
        .await
        .err()
        .unwrap_or_else(|| panic!("failed check must fail authentication"));
    assert_eq!(client.token_status(), None);

    let recovered_token = match &error {
        Error::TokenCheckFailed { token, source, .. } => {
            assert_eq!(token.status(), &TokenStatus::Pending);
            assert_eq!(
                token.expose_sensitive_token(),
                "23452345234523452345234523452345"
            );
            assert!(matches!(
                source.as_ref(),
                Error::Http {
                    operation: "check_token",
                    status: 500,
                    error_code: Some(code),
                    request_id: Some(request_id),
                    ..
                } if code == "CHECK_FAILED" && request_id == "check-request-123"
            ));
            token.expose_sensitive_token()
        }
        other => panic!("check failure must retain the created token: {other:?}"),
    };
    assert!(!format!("{error}").contains("23452345234523452345234523452345"));
    assert!(!format!("{error:?}").contains("23452345234523452345234523452345"));

    let retry = fixture_client_builder(&server)
        .existing_access_token(recovered_token)
        .build()
        .unwrap_or_else(|error| panic!("retry client must build: {error}"));
    let authentication = retry
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("reused token authentication must succeed: {error}"));
    let token = authentication
        .token()
        .unwrap_or_else(|| panic!("retry must install the reused token"));
    assert_eq!(token.status(), &TokenStatus::Normal);
    assert_eq!(
        token.expose_sensitive_token(),
        "23452345234523452345234523452345"
    );
    assert_eq!(retry.token_status(), Some(TokenStatus::Normal));
    assert_eq!(config.calls_async().await, 2);
    assert_eq!(create_pending.calls_async().await, 1);
    assert_eq!(check_failure.calls_async().await, 1);
    assert_eq!(create_reused.calls_async().await, 1);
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
                "token": "01230123012301230123012301230123",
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
        Error::HttpDecode {
            operation: "create_token",
            status: 200,
            source,
            ..
        } if matches!(source.as_ref(), Error::Decode {
            operation: "create_token",
            failure: DecodeFailure::InvalidField("token"),
        })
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
                "token": "34563456345634563456345634563456",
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
                "token": "45674567456745674567456745674567",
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
    let client = Client::builder(credentials, endpoints)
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
                "token": "01230123012301230123012301230123",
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
    let client = Client::builder(credentials, endpoints)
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
async fn token_expiring_during_local_preparation_is_refused_before_send_and_refunds_admission() {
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
                "token": "01230123012301230123012301230123",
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
    let advance_clock_on_nonce = Arc::new(AtomicBool::new(false));
    let advance_flag = Arc::clone(&advance_clock_on_nonce);
    let clock_for_nonce = clock.clone();
    let limiter = auth_limiter(3, Duration::from_secs(30));
    let client = Client::builder(credentials, endpoints)
        .clock(clock.clone())
        .nonce_source(move || {
            if advance_flag.swap(false, Ordering::SeqCst) {
                clock_for_nonce.set(
                    Timestamp::from_second(1_735_689_601)
                        .unwrap_or_else(|error| panic!("advanced clock must be valid: {error}")),
                );
            }
            Ok("fixed-nonce-123".to_owned())
        })
        .rate_limiter(limiter.clone())
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));

    client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture authentication must succeed: {error}"));
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));

    advance_clock_on_nonce.store(true, Ordering::SeqCst);
    let error = client
        .config()
        .await
        .err()
        .unwrap_or_else(|| panic!("token expiring during local preparation must be refused"));
    let expiry = Timestamp::from_millisecond(1_735_689_600_000)
        .unwrap_or_else(|error| panic!("fixture expiry must be valid: {error}"));
    let advanced = Timestamp::from_second(1_735_689_601)
        .unwrap_or_else(|error| panic!("advanced clock must be valid: {error}"));
    assert!(matches!(
        error,
        Error::TokenExpired {
            status: TokenStatus::Normal,
            expires_at,
            now,
        } if expires_at == expiry && now == advanced
    ));
    assert_eq!(config_authenticated.calls_async().await, 0);
    assert_eq!(config_unauthenticated.calls_async().await, 1);
    create.assert_async().await;
    assert_eq!(client.token_status(), Some(TokenStatus::Normal));

    limiter
        .try_acquire(RateLimitKind::Auth)
        .unwrap_or_else(|error| {
            panic!("token expiry during local preparation must refund admission: {error}")
        });
    let refused = limiter
        .try_acquire(RateLimitKind::Auth)
        .err()
        .unwrap_or_else(|| panic!("refunded slot must be consumed by the probe admission"));
    assert_eq!(refused.reason, RateLimitReason::WindowFull);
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
                Some("12341234123412341234123412341234"),
            );
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;
    let create_with_hint = server
        .mock_async(|when, then| {
            let when = expect_signed_headers(when.method(POST).path("/auth/tokens/create"), false);
            when.header("content-type", "application/json")
                .body(r#"{"token":"12341234123412341234123412341234"}"#);
            then.status(200).json_body(json!({
                "token": "12341234123412341234123412341234",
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
                "token": "56785678567856785678567856785678",
                "expires_at": 1_735_689_600_000_u64,
                "status": "NORMAL"
            }));
        })
        .await;

    let client = fixture_client_builder(&server)
        .existing_access_token("12341234123412341234123412341234")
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
    let client = Client::builder(credentials, endpoints)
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
        Error::HttpDecode {
            operation: "config",
            status: 200,
            source,
            ..
        } if matches!(source.as_ref(), Error::Decode {
            operation: "config",
            failure: DecodeFailure::MissingField("token_check_enabled"),
        })
    ));
    config.assert_async().await;
}

#[tokio::test(start_paused = true)]
async fn admission_deadline_expiry_returns_typed_rate_error_without_sending() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;
    // Paused Tokio time is safe here because admission expiry happens before
    // any HTTP request is sent; the outer timeout only guards the test bound.
    let limiter = auth_limiter(1, Duration::from_secs(30));
    limiter
        .try_acquire(RateLimitKind::Auth)
        .unwrap_or_else(|error| panic!("fixture admission must consume the only slot: {error}"));
    let client = fixture_client_builder(&server)
        .rate_limiter(limiter)
        .admission_timeout(Duration::from_millis(20))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));

    let outcome = tokio::time::timeout(Duration::from_millis(500), client.config())
        .await
        .unwrap_or_else(|_| panic!("admission deadline must expire within the test bound"));
    let error = outcome
        .err()
        .unwrap_or_else(|| panic!("admission must be refused"));
    assert!(matches!(
        error,
        Error::RateLimitExceeded {
            operation: "config",
            kind: RateLimitKind::Auth,
            reason: RateLimitReason::DeadlineElapsed,
            retry_after,
            ..
        } if retry_after > Duration::ZERO && retry_after <= Duration::from_secs(30)
    ));
    assert_eq!(config.calls_async().await, 0);
}

#[tokio::test(start_paused = true)]
async fn admission_timeout_defaults_to_request_timeout() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;
    // Paused Tokio time is safe: the admission deadline expires before any
    // HTTP request is sent, and the outer timeout only guards the test bound.
    let limiter = auth_limiter(1, Duration::from_secs(30));
    limiter
        .try_acquire(RateLimitKind::Auth)
        .unwrap_or_else(|error| panic!("fixture admission must consume the only slot: {error}"));
    let client = fixture_client_builder(&server)
        .rate_limiter(limiter)
        .request_timeout(Duration::from_millis(30))
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));

    let outcome = tokio::time::timeout(Duration::from_millis(500), client.config())
        .await
        .unwrap_or_else(|_| panic!("default admission timeout must follow request timeout"));
    let error = outcome
        .err()
        .unwrap_or_else(|| panic!("admission must be refused"));
    assert!(matches!(
        error,
        Error::RateLimitExceeded {
            operation: "config",
            kind: RateLimitKind::Auth,
            reason: RateLimitReason::DeadlineElapsed,
            ..
        }
    ));
    assert_eq!(config.calls_async().await, 0);
}

#[tokio::test]
async fn local_pre_send_failure_refunds_rate_admission() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;
    let limiter = auth_limiter(1, Duration::from_secs(30));
    let client = fixture_client_builder(&server)
        .rate_limiter(limiter.clone())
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

    limiter
        .try_acquire(RateLimitKind::Auth)
        .unwrap_or_else(|error| {
            panic!("a local pre-send failure must refund the rate admission: {error}")
        });
    let refused = limiter
        .try_acquire(RateLimitKind::Auth)
        .err()
        .unwrap_or_else(|| panic!("refunded slot must be consumed by the probe admission"));
    assert_eq!(refused.reason, RateLimitReason::WindowFull);
}

// Real time is intentional here: the test-only blocking nonce delay cannot
// advance paused Tokio time, and no request reaches the server. The 200 ms
// admission deadline and 400 ms delay bound the test.
#[tokio::test]
async fn permit_that_expires_during_local_preparation_is_refused_without_sending() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;
    let limiter = auth_limiter(1, Duration::from_secs(30));
    let nonce_calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&nonce_calls);
    let client = fixture_client_builder(&server)
        .rate_limiter(limiter.clone())
        .admission_timeout(Duration::from_millis(200))
        .nonce_source(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            // Test-only delay: the permit is granted before the deadline, and
            // this local preparation crosses the deadline before commit.
            std::thread::sleep(Duration::from_millis(400));
            Ok("fixed-nonce-123".to_owned())
        })
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));

    let outcome = tokio::time::timeout(Duration::from_secs(2), client.config())
        .await
        .unwrap_or_else(|_| panic!("expired permit must be refused within the test bound"));
    let error = outcome
        .err()
        .unwrap_or_else(|| panic!("expired permit must be refused"));
    assert!(matches!(
        error,
        Error::RateLimitExceeded {
            operation: "config",
            kind: RateLimitKind::Auth,
            reason: RateLimitReason::DeadlineElapsed,
            ..
        }
    ));
    assert_eq!(
        nonce_calls.load(Ordering::SeqCst),
        1,
        "local preparation must start before the commit deadline is checked"
    );
    assert_eq!(config.calls_async().await, 0);
    limiter
        .try_acquire(RateLimitKind::Auth)
        .unwrap_or_else(|error| {
            panic!("an expired permit must refund the rate admission: {error}")
        });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_window_permit_is_refused_at_commit_without_sending() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;
    let limiter = auth_limiter(1, Duration::from_millis(500));
    let block_next_nonce = Arc::new(AtomicBool::new(false));
    let block_flag = Arc::clone(&block_next_nonce);
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let client = fixture_client_builder(&server)
        .rate_limiter(limiter.clone())
        .nonce_source(move || {
            if block_flag.swap(false, Ordering::SeqCst) {
                started_tx
                    .send(())
                    .unwrap_or_else(|error| panic!("fixture start signal must send: {error}"));
                release_rx
                    .lock()
                    .unwrap_or_else(|error| {
                        panic!("fixture release lock must be available: {error}")
                    })
                    .recv()
                    .unwrap_or_else(|error| panic!("fixture release signal must arrive: {error}"));
            }
            Ok("fixed-nonce-123".to_owned())
        })
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    let task_client = client.clone();
    block_next_nonce.store(true, Ordering::SeqCst);
    let request = tokio::spawn(async move { task_client.config().await });
    tokio::task::spawn_blocking(move || started_rx.recv())
        .await
        .unwrap_or_else(|error| panic!("fixture start waiter must join: {error}"))
        .unwrap_or_else(|error| panic!("fixture nonce preparation must start: {error}"));

    // Real time is intentional: the window entry must age out while the
    // blocking nonce preparation holds the permit. A 500 ms window, a 550 ms
    // hold, and a fresh 500 ms slot bound the commit-refusal window.
    tokio::time::sleep(Duration::from_millis(550)).await;
    limiter
        .try_acquire(RateLimitKind::Auth)
        .unwrap_or_else(|error| panic!("fixture must refill the expired slot: {error}"));
    release_tx
        .send(())
        .unwrap_or_else(|error| panic!("fixture release signal must send: {error}"));
    let error = request
        .await
        .unwrap_or_else(|error| panic!("fixture request task must join: {error}"))
        .err()
        .unwrap_or_else(|| panic!("stale window permit must be refused at commit"));
    assert!(matches!(
        error,
        Error::RateLimitExceeded {
            operation: "config",
            kind: RateLimitKind::Auth,
            reason: RateLimitReason::WindowFull,
            retry_after,
            ..
        } if retry_after > Duration::ZERO && retry_after <= Duration::from_millis(500)
    ));
    assert_eq!(config.calls_async().await, 0);
}

#[tokio::test]
async fn public_rate_permit_and_deadline_types_are_exported() {
    let limiter = auth_limiter(1, Duration::from_secs(30));
    let deadline: Instant = Instant::now() + Duration::from_secs(1);
    let permit: RatePermit = limiter
        .acquire_until(RateLimitKind::Auth, deadline)
        .await
        .unwrap_or_else(|error| panic!("fixture admission must succeed: {error}"));
    assert_eq!(permit.kind(), RateLimitKind::Auth);
    assert!(!permit.is_exit());
    assert_eq!(permit.deadline(), Some(deadline));
    permit
        .commit()
        .unwrap_or_else(|error| panic!("fixture permit must commit: {error}"));

    let refused = limiter
        .try_acquire(RateLimitKind::Auth)
        .err()
        .unwrap_or_else(|| panic!("committed permit must consume the only slot"));
    assert_eq!(refused.reason, RateLimitReason::WindowFull);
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
    assert_eq!(refused.reason, RateLimitReason::WindowFull);
    assert!(refused.retry_after > Duration::ZERO);
    assert!(refused.retry_after <= Duration::from_secs(30));
    config.assert_async().await;
}

#[test]
fn client_updates_and_validates_shared_exit_reserve() {
    let credentials = Credentials::new("synthetic-key", "synthetic-secret")
        .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
    let limiter = RateLimiter::new(us_production_rate_config());
    let client = Client::builder(credentials, remote_endpoints())
        .rate_limiter(limiter.clone())
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));

    client
        .set_exit_reserve(DEFAULT_MAX_EXIT_RESERVE)
        .unwrap_or_else(|error| panic!("maximum reserve must be accepted: {error}"));
    assert_eq!(limiter.config().exit_reserve(), DEFAULT_MAX_EXIT_RESERVE);
    assert!(
        client
            .set_exit_reserve(DEFAULT_MAX_EXIT_RESERVE + 1)
            .is_err()
    );
    assert_eq!(limiter.config().exit_reserve(), DEFAULT_MAX_EXIT_RESERVE);
    client
        .set_exit_reserve(0)
        .unwrap_or_else(|error| panic!("releasing the reserve must succeed: {error}"));
    assert_eq!(limiter.config().exit_reserve(), 0);
}

#[test]
fn builder_default_exit_reserve_max_is_fifty() {
    assert_eq!(DEFAULT_MAX_EXIT_RESERVE, 50);
    let client = Client::builder(
        synthetic_credentials(),
        built_in_endpoints(Region::Us, Environment::Production),
    )
    .build()
    .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    client
        .set_exit_reserve(DEFAULT_MAX_EXIT_RESERVE)
        .unwrap_or_else(|error| panic!("default maximum reserve must be accepted: {error}"));
    assert!(matches!(
        client.set_exit_reserve(DEFAULT_MAX_EXIT_RESERVE + 1),
        Err(Error::Configuration(
            ConfigurationError::ExitReserveExceedsMaximum
        ))
    ));
}

#[test]
fn builder_max_exit_reserve_limits_the_limiter_it_creates() {
    let client = Client::builder(
        synthetic_credentials(),
        built_in_endpoints(Region::Us, Environment::Production),
    )
    .max_exit_reserve(10)
    .build()
    .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    client
        .set_exit_reserve(10)
        .unwrap_or_else(|error| panic!("builder maximum reserve must be accepted: {error}"));
    assert!(matches!(
        client.set_exit_reserve(11),
        Err(Error::Configuration(
            ConfigurationError::ExitReserveExceedsMaximum
        ))
    ));

    let over_max = us_production_rate_config()
        .with_exit_reserve(11)
        .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
    let error = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limits(over_max)
        .max_exit_reserve(10)
        .build()
        .err()
        .unwrap_or_else(|| panic!("a reserve above the builder maximum must fail the build"));
    assert!(matches!(
        error,
        Error::Configuration(ConfigurationError::ExitReserveExceedsMaximum)
    ));

    let at_max = us_production_rate_config()
        .with_exit_reserve(10)
        .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
    let client = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limits(at_max)
        .max_exit_reserve(10)
        .build()
        .unwrap_or_else(|error| panic!("reserve at the builder maximum must build: {error}"));
    client
        .set_exit_reserve(10)
        .unwrap_or_else(|error| panic!("reserve at the builder maximum must be accepted: {error}"));
    assert!(client.set_exit_reserve(11).is_err());
}

#[test]
fn builder_max_exit_reserve_applies_after_rate_limits_config() {
    let custom = us_production_rate_config()
        .with_max_exit_reserve(75)
        .unwrap_or_else(|error| panic!("custom maximum must be valid: {error}"))
        .with_exit_reserve(10)
        .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));

    let config_then_max = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limits(custom)
        .max_exit_reserve(10)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    config_then_max
        .set_exit_reserve(10)
        .unwrap_or_else(|error| panic!("builder maximum must be accepted: {error}"));
    assert!(config_then_max.set_exit_reserve(11).is_err());

    let max_then_config = Client::builder(synthetic_credentials(), remote_endpoints())
        .max_exit_reserve(10)
        .rate_limits(custom)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    max_then_config
        .set_exit_reserve(10)
        .unwrap_or_else(|error| panic!("builder maximum must be accepted: {error}"));
    assert!(max_then_config.set_exit_reserve(11).is_err());

    let high = us_production_rate_config()
        .with_max_exit_reserve(75)
        .unwrap_or_else(|error| panic!("custom maximum must be valid: {error}"))
        .with_exit_reserve(75)
        .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
    let high_client = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limits(high)
        .build()
        .unwrap_or_else(|error| panic!("config maximum must survive the builder: {error}"));
    high_client
        .set_exit_reserve(75)
        .unwrap_or_else(|error| panic!("config maximum reserve must be accepted: {error}"));
    assert!(high_client.set_exit_reserve(76).is_err());

    let error = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limits(high)
        .max_exit_reserve(50)
        .build()
        .err()
        .unwrap_or_else(|| {
            panic!("builder maximum below the configured reserve must fail the build")
        });
    assert!(matches!(
        error,
        Error::Configuration(ConfigurationError::ExitReserveExceedsMaximum)
    ));
    let error = Client::builder(synthetic_credentials(), remote_endpoints())
        .max_exit_reserve(50)
        .rate_limits(high)
        .build()
        .err()
        .unwrap_or_else(|| {
            panic!("a builder maximum set before rate_limits must still be applied")
        });
    assert!(matches!(
        error,
        Error::Configuration(ConfigurationError::ExitReserveExceedsMaximum)
    ));
}

#[test]
fn shared_limiter_keeps_its_own_exit_reserve_maximum() {
    let shared_config = us_production_rate_config()
        .with_max_exit_reserve(75)
        .unwrap_or_else(|error| panic!("custom maximum must be valid: {error}"));
    let shared = RateLimiter::new(shared_config);
    let client = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limiter(shared.clone())
        .max_exit_reserve(10)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    client
        .set_exit_reserve(75)
        .unwrap_or_else(|error| panic!("shared limiter maximum must be accepted: {error}"));
    assert_eq!(shared.config().exit_reserve(), 75);
    assert_eq!(shared.config().max_exit_reserve(), 75);
    assert!(client.set_exit_reserve(76).is_err());
    assert_eq!(shared.config().exit_reserve(), 75);

    let default_shared = RateLimiter::new(us_production_rate_config());
    let client = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limiter(default_shared.clone())
        .max_exit_reserve(75)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    assert!(
        client.set_exit_reserve(75).is_err(),
        "a shared limiter's own default maximum of 50 must not be raised by the builder"
    );
    assert_eq!(default_shared.config().exit_reserve(), 0);
    assert_eq!(default_shared.config().max_exit_reserve(), 50);

    let override_shared = RateLimiter::new(us_production_rate_config());
    let config = us_production_rate_config()
        .with_exit_reserve(10)
        .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
    let client = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limits(config)
        .rate_limiter(override_shared.clone())
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    client
        .set_exit_reserve(5)
        .unwrap_or_else(|error| panic!("shared limiter reserve must be accepted: {error}"));
    assert_eq!(
        override_shared.config().exit_reserve(),
        5,
        "a rate_limiter set after rate_limits must take precedence"
    );
}

#[test]
fn rate_limits_replaces_a_shared_limiter() {
    let shared = RateLimiter::default();
    let config = us_production_rate_config()
        .with_exit_reserve(10)
        .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
    let client = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limiter(shared.clone())
        .rate_limits(config)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    client
        .set_exit_reserve(10)
        .unwrap_or_else(|error| panic!("replacement limiter reserve must be accepted: {error}"));
    client.set_exit_reserve(11).unwrap_or_else(|error| {
        panic!("replacement limiter default maximum must allow 11: {error}")
    });
    assert_eq!(
        shared.config().exit_reserve(),
        0,
        "the shared limiter must not be mutated after rate_limits replaces it"
    );
    assert_eq!(shared.config().max_exit_reserve(), 50);
}

#[test]
fn zero_and_low_builder_max_exit_reserve_are_validated() {
    let zero = Client::builder(synthetic_credentials(), remote_endpoints())
        .max_exit_reserve(0)
        .build()
        .unwrap_or_else(|error| panic!("zero maximum with zero reserve must build: {error}"));
    zero.set_exit_reserve(0)
        .unwrap_or_else(|error| panic!("zero reserve at zero maximum must be accepted: {error}"));
    assert!(matches!(
        zero.set_exit_reserve(1),
        Err(Error::Configuration(
            ConfigurationError::ExitReserveExceedsMaximum
        ))
    ));

    let reserved = us_production_rate_config()
        .with_exit_reserve(1)
        .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
    let error = Client::builder(synthetic_credentials(), remote_endpoints())
        .rate_limits(reserved)
        .max_exit_reserve(0)
        .build()
        .err()
        .unwrap_or_else(|| panic!("reserve above a zero builder maximum must fail the build"));
    assert!(matches!(
        error,
        Error::Configuration(ConfigurationError::ExitReserveExceedsMaximum)
    ));

    let one = Client::builder(
        synthetic_credentials(),
        built_in_endpoints(Region::Us, Environment::Production),
    )
    .max_exit_reserve(1)
    .build()
    .unwrap_or_else(|error| panic!("low maximum with zero reserve must build: {error}"));
    one.set_exit_reserve(1).unwrap_or_else(|error| {
        panic!("reserve at a one-request maximum must be accepted: {error}")
    });
    assert!(one.set_exit_reserve(2).is_err());
}

#[test]
fn effective_exit_reserve_is_bounded_by_order_mutation_limit() {
    let custom = Client::builder(synthetic_credentials(), remote_endpoints())
        .max_exit_reserve(10)
        .build()
        .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
    custom.set_exit_reserve(1).unwrap_or_else(|error| {
        panic!("custom endpoints use the US production order limit 600; reserve 1 must be accepted: {error}")
    });
    custom.set_exit_reserve(10).unwrap_or_else(|error| {
        panic!("custom endpoints allow reserves below the builder maximum: {error}")
    });
    assert!(
        matches!(
            custom.set_exit_reserve(11),
            Err(Error::Configuration(
                ConfigurationError::ExitReserveExceedsMaximum
            ))
        ),
        "the builder maximum of 10 must still bound the custom endpoint reserve"
    );

    let au = Client::builder(
        synthetic_credentials(),
        built_in_endpoints(Region::Au, Environment::Production),
    )
    .build()
    .unwrap_or_else(|error| panic!("AU production client must build: {error}"));
    au.set_exit_reserve(14).unwrap_or_else(|error| {
        panic!("reserve below the AU order limit must be accepted: {error}")
    });
    assert!(matches!(
        au.set_exit_reserve(15),
        Err(Error::Configuration(
            ConfigurationError::ExitReserveExhaustsCapacity
        ))
    ));
}

#[test]
fn builder_rejects_zero_limits_and_invalid_existing_tokens() {
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints())
            .request_timeout(Duration::ZERO),
        ConfigurationError::InvalidRequestTimeout,
        "zero request timeout",
    );
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints()).response_limit(0),
        ConfigurationError::InvalidResponseLimit,
        "zero response limit",
    );
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints())
            .token_poll_interval(Duration::ZERO),
        ConfigurationError::InvalidTokenPollInterval,
        "zero token poll interval",
    );
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints())
            .token_wait_timeout(Duration::ZERO),
        ConfigurationError::InvalidTokenWaitDuration,
        "zero token wait timeout",
    );
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints())
            .token_wait_timeout(Duration::MAX),
        ConfigurationError::InvalidTokenWaitDuration,
        "unrepresentable token wait timeout",
    );
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints())
            .existing_access_token(" padded "),
        ConfigurationError::InvalidExistingToken,
        "padded existing access token",
    );
    for token in [
        "",
        "existing token",
        "t\u{00f6}ken",
        "0123012301230123012301230123012",
        "012301230123012301230123012301230",
        "0123012301230123012301230123012g",
    ] {
        assert_configuration_error(
            Client::builder(synthetic_credentials(), remote_endpoints())
                .existing_access_token(token),
            ConfigurationError::InvalidExistingToken,
            &format!("existing access token {token:?}"),
        );
    }
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints())
            .admission_timeout(Duration::ZERO),
        ConfigurationError::InvalidAdmissionTimeout,
        "zero admission timeout",
    );
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints())
            .admission_timeout(Duration::MAX),
        ConfigurationError::InvalidAdmissionTimeout,
        "unrepresentable admission timeout",
    );
    assert_configuration_error(
        Client::builder(synthetic_credentials(), remote_endpoints()).request_timeout(Duration::MAX),
        ConfigurationError::InvalidAdmissionTimeout,
        "unrepresentable defaulted admission timeout",
    );
}

#[tokio::test]
async fn unrepresentable_token_wait_timeout_fails_build_before_any_network_request() {
    let server = MockServer::start_async().await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": true}));
        })
        .await;

    assert_configuration_error(
        fixture_client_builder(&server).token_wait_timeout(Duration::MAX),
        ConfigurationError::InvalidTokenWaitDuration,
        "unrepresentable token wait timeout",
    );
    assert_eq!(config.calls_async().await, 0);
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
