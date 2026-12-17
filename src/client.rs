// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Signed Webull HTTP client and token lifecycle.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use futures_util::StreamExt as _;
use parking_lot::Mutex;
use reqwest::{
    Method,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;

use crate::{
    AccessToken, ApiConfig, Authentication, Credentials, Endpoints, Error, TokenStatus,
    VenueMessage, auth,
    error::{ConfigurationError, TransportFailure},
    signing::{self, SigningInputs},
    time::{Clock, SystemClock},
};

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_RESPONSE_LIMIT: usize = 16 * 1024 * 1024;
const DEFAULT_TOKEN_WAIT_TIMEOUT: Duration = Duration::from_mins(5);
const DEFAULT_TOKEN_POLL_INTERVAL: Duration = Duration::from_secs(5);
const API_VERSION: &str = "v3";
const OPERATION_CONFIG: &str = "config";
const OPERATION_CREATE_TOKEN: &str = "create_token";
const OPERATION_CHECK_TOKEN: &str = "check_token";
const HEADER_APP_KEY: &str = "x-app-key";
const HEADER_SIGNATURE: &str = "x-signature";
const HEADER_SIGNATURE_ALGORITHM: &str = "x-signature-algorithm";
const HEADER_SIGNATURE_VERSION: &str = "x-signature-version";
const HEADER_TIMESTAMP: &str = "x-timestamp";
const HEADER_NONCE: &str = "x-signature-nonce";
const HEADER_VERSION: &str = "x-version";
const HEADER_ACCESS_TOKEN: &str = "x-access-token";
const HEADER_REQUEST_ID: &str = "x-request-id";
const USER_AGENT: &str = concat!("webull-client/", env!("CARGO_PKG_VERSION"));

/// Builder for a [`Client`].
#[must_use = "a ClientBuilder does nothing until build is called"]
pub struct ClientBuilder {
    credentials: Credentials,
    endpoints: Endpoints,
    request_timeout: Duration,
    response_limit: usize,
    clock: Arc<dyn Clock>,
    nonce_source: Arc<dyn Fn() -> Result<String, Error> + Send + Sync>,
    existing_access_token: Option<SecretString>,
    token_wait_timeout: Duration,
    token_poll_interval: Duration,
}

impl ClientBuilder {
    /// Replaces the default Webull Australia production endpoints.
    pub fn endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Sets the per-request HTTP timeout. The default is 15 seconds.
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets the maximum response body size in bytes. The default is 16 MiB.
    pub fn response_limit(mut self, limit: usize) -> Self {
        self.response_limit = limit;
        self
    }

    /// Replaces the wall clock used to timestamp signed requests.
    pub fn clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Replaces the source of per-request signature nonces.
    ///
    /// The source must return a fresh nonce for every request. Production
    /// callers should keep the default cryptographic random source.
    pub fn nonce_source(
        mut self,
        source: impl Fn() -> Result<String, Error> + Send + Sync + 'static,
    ) -> Self {
        self.nonce_source = Arc::new(source);
        self
    }

    /// Installs a previously verified access token for reuse.
    ///
    /// [`Client::authenticate`] passes this value to the create-token request
    /// so the provider can validate and reuse the existing token instead of
    /// creating a new 2FA challenge. The token is not sent as an active
    /// request header until authentication succeeds.
    pub fn existing_access_token(mut self, token: impl Into<String>) -> Self {
        self.existing_access_token = Some(SecretString::from(token.into()));
        self
    }

    /// Sets how long [`Client::authenticate`] waits for a pending token.
    ///
    /// The default is five minutes, matching the provider's verification window.
    pub fn token_wait_timeout(mut self, timeout: Duration) -> Self {
        self.token_wait_timeout = timeout;
        self
    }

    /// Sets the interval between token status checks while verification is pending.
    ///
    /// The default is five seconds.
    pub fn token_poll_interval(mut self, interval: Duration) -> Self {
        self.token_poll_interval = interval;
        self
    }

    /// Builds the client.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when a timeout or limit is zero, a
    /// supplied existing token is invalid, or TLS/HTTP client setup fails.
    pub fn build(self) -> Result<Client, Error> {
        if self.request_timeout.is_zero() {
            return Err(Error::Configuration(
                ConfigurationError::InvalidRequestTimeout,
            ));
        }
        if self.response_limit == 0 {
            return Err(Error::Configuration(
                ConfigurationError::InvalidResponseLimit,
            ));
        }
        if self.token_poll_interval.is_zero() {
            return Err(Error::Configuration(
                ConfigurationError::InvalidTokenPollInterval,
            ));
        }
        if self.token_wait_timeout.is_zero() {
            return Err(Error::Configuration(
                ConfigurationError::InvalidTokenWaitDuration,
            ));
        }
        if let Some(existing) = &self.existing_access_token {
            let value = existing.expose_secret();
            if value.is_empty() || value.trim() != value || value.chars().any(char::is_control) {
                return Err(Error::Configuration(
                    ConfigurationError::InvalidExistingToken,
                ));
            }
        }
        let http = build_http_client(self.request_timeout)?;
        Ok(Client {
            credentials: Arc::new(self.credentials),
            endpoints: self.endpoints,
            http,
            response_limit: self.response_limit,
            clock: self.clock,
            nonce_source: self.nonce_source,
            token: Arc::new(Mutex::new(None)),
            existing_access_token: Arc::new(Mutex::new(self.existing_access_token)),
            token_wait_timeout: self.token_wait_timeout,
            token_poll_interval: self.token_poll_interval,
        })
    }
}

/// Async Webull `OpenAPI` client.
///
/// Clones share the HTTP connection pool and the installed access token. The
/// caller owns the Tokio runtime; the client spawns no background tasks and
/// performs no automatic mutation retries.
#[derive(Clone)]
pub struct Client {
    credentials: Arc<Credentials>,
    endpoints: Endpoints,
    http: reqwest::Client,
    response_limit: usize,
    clock: Arc<dyn Clock>,
    nonce_source: Arc<dyn Fn() -> Result<String, Error> + Send + Sync>,
    token: Arc<Mutex<Option<AccessToken>>>,
    existing_access_token: Arc<Mutex<Option<SecretString>>>,
    token_wait_timeout: Duration,
    token_poll_interval: Duration,
}

impl Client {
    /// Starts a client builder for the supplied app credentials.
    pub fn builder(credentials: Credentials) -> ClientBuilder {
        ClientBuilder {
            credentials,
            endpoints: Endpoints::default(),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            response_limit: DEFAULT_RESPONSE_LIMIT,
            clock: Arc::new(SystemClock),
            nonce_source: Arc::new(generate_nonce),
            existing_access_token: None,
            token_wait_timeout: DEFAULT_TOKEN_WAIT_TIMEOUT,
            token_poll_interval: DEFAULT_TOKEN_POLL_INTERVAL,
        }
    }

    /// Returns the configured endpoint base URL.
    #[must_use]
    pub fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    /// Returns the installed access token's status without exposing its value.
    #[must_use]
    pub fn token_status(&self) -> Option<TokenStatus> {
        self.token
            .lock()
            .as_ref()
            .map(|token| token.status().clone())
    }

    /// Removes the installed token and any pending existing-token hint.
    pub fn clear_access_token(&self) {
        *self.token.lock() = None;
        *self.existing_access_token.lock() = None;
    }

    /// Reads `GET /openapi/config`.
    ///
    /// # Errors
    ///
    /// Returns an error for transport, HTTP, size-bound, or decode failures.
    pub async fn config(&self) -> Result<ApiConfig, Error> {
        let query = BTreeMap::new();
        let body = self
            .send_signed(SignedRequest {
                operation: OPERATION_CONFIG,
                method: Method::GET,
                path: "/openapi/config",
                version: API_VERSION,
                query: &query,
                body: None,
            })
            .await?;
        auth::decode_config(OPERATION_CONFIG, &body)
    }

    /// Runs the documented Webull authentication flow.
    ///
    /// The client reads `/openapi/config`. When token checking is disabled it
    /// clears any installed token and returns [`Authentication::TokenNotRequired`].
    /// Otherwise it creates or reuses an access token (including a token
    /// supplied through [`ClientBuilder::existing_access_token`]), waits for a
    /// `PENDING` token to become `NORMAL` by polling `/auth/tokens/check`, and
    /// installs the usable token on the client for subsequent requests.
    ///
    /// # Errors
    ///
    /// Returns an error for configuration, transport, HTTP, size-bound, or
    /// decode failures; when the token status is invalid, expired, or
    /// unrecognized; or when verification does not complete before the
    /// configured wait timeout.
    pub async fn authenticate(&self) -> Result<Authentication, Error> {
        let config = self.config().await?;
        if !config.token_check_enabled {
            self.clear_access_token();
            return Ok(Authentication::TokenNotRequired);
        }

        let existing = self.existing_token_for_create();
        let existing_value = existing.as_ref().map(ExposeSecret::expose_secret);
        let mut token = self.create_token_request(existing_value).await?;
        let deadline = tokio::time::Instant::now()
            .checked_add(self.token_wait_timeout)
            .ok_or(Error::Configuration(
                ConfigurationError::InvalidTokenWaitDuration,
            ))?;

        loop {
            match token.status() {
                TokenStatus::Normal => {
                    self.install_token(&token);
                    return Ok(Authentication::Token(token));
                }
                TokenStatus::Pending => {}
                status => {
                    return Err(Error::TokenNotUsable {
                        status: status.clone(),
                    });
                }
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(Error::TokenWaitTimeout {
                    timeout: self.token_wait_timeout,
                    last_status: token.status().clone(),
                });
            }
            let remaining = deadline.saturating_duration_since(now);
            tokio::time::sleep(self.token_poll_interval.min(remaining)).await;
            token = self.check_token_request(&token).await?;
        }
    }

    async fn create_token_request(&self, existing: Option<&str>) -> Result<AccessToken, Error> {
        let query = BTreeMap::new();
        let body = auth::encode_token_request(existing)?;
        let response = self
            .send_signed(SignedRequest {
                operation: OPERATION_CREATE_TOKEN,
                method: Method::POST,
                path: "/auth/tokens/create",
                version: API_VERSION,
                query: &query,
                body: Some(body.as_slice()),
            })
            .await?;
        auth::decode_token(OPERATION_CREATE_TOKEN, &response)
    }

    async fn check_token_request(&self, token: &AccessToken) -> Result<AccessToken, Error> {
        let query = BTreeMap::new();
        let body = auth::encode_token_request(Some(token.expose_sensitive_token()))?;
        let response = self
            .send_signed(SignedRequest {
                operation: OPERATION_CHECK_TOKEN,
                method: Method::POST,
                path: "/auth/tokens/check",
                version: API_VERSION,
                query: &query,
                body: Some(body.as_slice()),
            })
            .await?;
        auth::decode_token(OPERATION_CHECK_TOKEN, &response)
    }

    fn existing_token_for_create(&self) -> Option<SecretString> {
        if let Some(token) = self.token.lock().as_ref() {
            return Some(SecretString::from(
                token.expose_sensitive_token().to_owned(),
            ));
        }
        self.existing_access_token.lock().clone()
    }

    fn install_token(&self, token: &AccessToken) {
        *self.token.lock() = Some(token.clone());
        *self.existing_access_token.lock() = None;
    }

    async fn send_signed(&self, request: SignedRequest<'_>) -> Result<Vec<u8>, Error> {
        let mut url = self.endpoints.url(request.path)?;
        if !request.query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (name, values) in request.query {
                let mut sorted = values.clone();
                sorted.sort();
                for value in &sorted {
                    pairs.append_pair(name, value);
                }
            }
        }

        let host = host_header_value(&url)?;
        let timestamp = self.clock.now();
        let timestamp_text = format_timestamp(timestamp)?;
        let nonce = (self.nonce_source)()?;
        if nonce.is_empty() || nonce.bytes().any(|byte| !(0x21..=0x7e).contains(&byte)) {
            return Err(Error::Signing);
        }
        let signature = signing::sign(
            &self.credentials,
            &SigningInputs {
                host: &host,
                path: url.path(),
                query: request.query,
                body: request.body,
                timestamp: &timestamp_text,
                nonce: &nonce,
            },
        )?;

        let headers = self.request_headers(
            &host,
            &timestamp_text,
            &nonce,
            &signature,
            request.version,
            request.body.is_some(),
        )?;
        let mut builder = self.http.request(request.method, url).headers(headers);
        if let Some(body) = request.body {
            builder = builder.body(body.to_vec());
        }
        let response = builder.send().await.map_err(|error| Error::Transport {
            operation: request.operation,
            category: if error.is_timeout() {
                TransportFailure::ResponseHeadersTimeout
            } else {
                TransportFailure::ResponseHeadersFailed
            },
        })?;

        let status = response.status();
        let request_id = response
            .headers()
            .get(HEADER_REQUEST_ID)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        if !status.is_success() {
            let body = read_bounded_response(request.operation, response, self.response_limit)
                .await
                .unwrap_or_default();
            return Err(http_error(
                request.operation,
                status.as_u16(),
                request_id,
                &body,
            ));
        }
        read_bounded_response(request.operation, response, self.response_limit).await
    }

    fn request_headers(
        &self,
        host: &str,
        timestamp: &str,
        nonce: &str,
        signature: &str,
        version: &str,
        has_body: bool,
    ) -> Result<HeaderMap, Error> {
        let mut headers = HeaderMap::new();
        insert_header(
            &mut headers,
            HeaderName::from_static(HEADER_APP_KEY),
            self.credentials.app_key(),
            true,
        )?;
        insert_header(
            &mut headers,
            HeaderName::from_static(HEADER_TIMESTAMP),
            timestamp,
            false,
        )?;
        insert_header(
            &mut headers,
            HeaderName::from_static(HEADER_SIGNATURE_ALGORITHM),
            signing::SIGNATURE_ALGORITHM,
            false,
        )?;
        insert_header(
            &mut headers,
            HeaderName::from_static(HEADER_SIGNATURE_VERSION),
            signing::SIGNATURE_VERSION,
            false,
        )?;
        insert_header(
            &mut headers,
            HeaderName::from_static(HEADER_NONCE),
            nonce,
            false,
        )?;
        insert_header(
            &mut headers,
            HeaderName::from_static(HEADER_VERSION),
            version,
            false,
        )?;
        insert_header(
            &mut headers,
            HeaderName::from_static(HEADER_SIGNATURE),
            signature,
            true,
        )?;
        insert_header(&mut headers, header::HOST, host, false)?;
        insert_header(&mut headers, header::USER_AGENT, USER_AGENT, false)?;
        if let Some(token) = self.active_token() {
            insert_header(
                &mut headers,
                HeaderName::from_static(HEADER_ACCESS_TOKEN),
                token.expose_secret(),
                true,
            )?;
        }
        if has_body {
            insert_header(
                &mut headers,
                header::CONTENT_TYPE,
                "application/json",
                false,
            )?;
        }
        Ok(headers)
    }

    fn active_token(&self) -> Option<SecretString> {
        self.token
            .lock()
            .as_ref()
            .map(|token| SecretString::from(token.expose_sensitive_token().to_owned()))
    }
}

struct SignedRequest<'a> {
    operation: &'static str,
    method: Method,
    path: &'static str,
    version: &'static str,
    query: &'a BTreeMap<String, Vec<String>>,
    body: Option<&'a [u8]>,
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, Error> {
    let roots = webpki_roots::TLS_SERVER_ROOTS
        .iter()
        .cloned()
        .collect::<rustls::RootCertStore>();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Configuration(ConfigurationError::TlsSetup))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .http1_only()
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(4)
        .timeout(timeout)
        .build()
        .map_err(|_| Error::Configuration(ConfigurationError::HttpClientBuild))
}

fn host_header_value(url: &url::Url) -> Result<String, Error> {
    let host = url
        .host_str()
        .ok_or(Error::Configuration(ConfigurationError::InvalidEndpoint))?;
    let mut value = host.to_owned();
    if let Some(port) = url.port() {
        value.push(':');
        value.push_str(&port.to_string());
    }
    Ok(value)
}

fn format_timestamp(timestamp: jiff::Timestamp) -> Result<String, Error> {
    jiff::fmt::strtime::format("%Y-%m-%dT%H:%M:%SZ", timestamp).map_err(|_| Error::Signing)
}

fn insert_header(
    headers: &mut HeaderMap,
    name: HeaderName,
    value: &str,
    sensitive: bool,
) -> Result<(), Error> {
    let mut header =
        HeaderValue::from_str(value).map_err(|_| Error::Validation("invalid request header"))?;
    header.set_sensitive(sensitive);
    headers.insert(name, header);
    Ok(())
}

async fn read_bounded_response(
    operation: &'static str,
    response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, Error> {
    let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
    if response
        .content_length()
        .is_some_and(|length| length > limit_u64)
    {
        return Err(Error::ResponseTooLarge { operation, limit });
    }
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| Error::Transport {
            operation,
            category: if error.is_timeout() {
                TransportFailure::ResponseBodyTimeout
            } else {
                TransportFailure::ResponseBodyFailed
            },
        })?;
        let next = body
            .len()
            .checked_add(chunk.len())
            .ok_or(Error::Configuration(ConfigurationError::LimitOverflow))?;
        if next > limit {
            return Err(Error::ResponseTooLarge { operation, limit });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn http_error(
    operation: &'static str,
    status: u16,
    request_id: Option<String>,
    body: &[u8],
) -> Error {
    let value = serde_json::from_slice::<Value>(body).ok();
    let error_code = value
        .as_ref()
        .and_then(|value| value.get("error_code").or_else(|| value.get("code")))
        .and_then(scalar_text);
    let message = value
        .as_ref()
        .and_then(|value| value.get("message").or_else(|| value.get("msg")))
        .and_then(|value| value.as_str())
        .map(|text| VenueMessage::new(text.to_owned()));
    Error::Http {
        operation,
        status,
        error_code,
        request_id,
        message,
    }
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn generate_nonce() -> Result<String, Error> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Randomness)?;
    let mut nonce = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        nonce.push(char::from(HEX[usize::from(byte >> 4)]));
        nonce.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok(nonce)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_format_is_utc_seconds_without_fraction() {
        let timestamp = jiff::Timestamp::from_second(1_700_000_000)
            .unwrap_or_else(|error| panic!("fixture timestamp must be valid: {error}"));
        assert_eq!(
            format_timestamp(timestamp).unwrap_or_else(|error| panic!("format failed: {error}")),
            "2023-11-14T22:13:20Z"
        );
    }

    #[test]
    fn generated_nonces_are_32_lowercase_hex_characters_and_vary() {
        let first = generate_nonce().unwrap_or_else(|error| panic!("nonce failed: {error}"));
        let second = generate_nonce().unwrap_or_else(|error| panic!("nonce failed: {error}"));
        assert_eq!(first.len(), 32);
        assert!(
            first
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_ne!(first, second);
    }

    #[test]
    fn http_error_redacts_message_text_and_retains_safe_evidence() {
        let error = http_error(
            OPERATION_CREATE_TOKEN,
            417,
            Some("request-123".to_owned()),
            br#"{"error_code":"VERIFY_FAILURE_EXCEED_LIMIT","message":"sensitive detail"}"#,
        );
        assert!(matches!(
            &error,
            Error::Http {
                operation: "create_token",
                status: 417,
                error_code: Some(code),
                request_id: Some(request_id),
                ..
            } if code == "VERIFY_FAILURE_EXCEED_LIMIT" && request_id == "request-123"
        ));
        assert!(!format!("{error} {error:?}").contains("sensitive detail"));
        assert_eq!(error.error_code(), Some("VERIFY_FAILURE_EXCEED_LIMIT"));
        if let Error::Http {
            message: Some(message),
            ..
        } = &error
        {
            assert_eq!(message.expose_sensitive_text(), "sensitive detail");
        } else {
            panic!("fixture error must retain the provider message");
        }
    }
}
