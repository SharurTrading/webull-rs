// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Authenticated client operations and token lifecycle.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use parking_lot::Mutex;
use reqwest::Method;
use secrecy::{ExposeSecret, SecretString};

use crate::{
    auth::{self, AccessToken, ApiConfig, Authentication, Credentials, TokenStatus},
    client::{
        builder::ClientBuilder,
        transport::{SignedRequest, TransportContext, execute_signed},
    },
    core::{Clock, ConfigurationError, Endpoints, Error, RateLimitKind, RateLimiter},
};

const API_VERSION: &str = "v3";
const OPERATION_CONFIG: &str = "config";
const OPERATION_CREATE_TOKEN: &str = "create_token";
const OPERATION_CHECK_TOKEN: &str = "check_token";

/// Async Webull `OpenAPI` client.
///
/// Clones share the HTTP connection pool and the installed access token. The
/// caller owns the Tokio runtime; the client spawns no background tasks and
/// performs no automatic mutation retries.
#[derive(Clone)]
pub struct Client {
    pub(super) credentials: Arc<Credentials>,
    pub(super) endpoints: Endpoints,
    pub(super) http: reqwest::Client,
    pub(super) response_limit: usize,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) nonce_source: Arc<dyn Fn() -> Result<String, Error> + Send + Sync>,
    pub(super) token: Arc<Mutex<Option<AccessToken>>>,
    pub(super) existing_access_token: Arc<Mutex<Option<SecretString>>>,
    pub(super) token_wait_timeout: Duration,
    pub(super) token_poll_interval: Duration,
    pub(super) rate_limiter: RateLimiter,
}

impl Client {
    /// Starts a client builder for the supplied app credentials.
    pub fn builder(credentials: Credentials) -> ClientBuilder {
        ClientBuilder::new(credentials)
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

    /// Replaces the order-mutation exit reserve on this client's shared limiter.
    ///
    /// Ordinary order-mutation requests stop below
    /// `order_mutation.max_requests() - reserve`; exit requests may use the
    /// full order-mutation limit. Zero releases the reserve. Every clone
    /// sharing the limiter observes the latest replacement, and waiting
    /// ordinary requests are rechecked immediately.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when `reserve` exceeds the maximum of
    /// 50 requests or is not smaller than the order-mutation request limit.
    /// Invalid changes preserve the current reserve and all admission state.
    pub fn set_exit_reserve(&self, reserve: usize) -> Result<(), Error> {
        self.rate_limiter.set_exit_reserve(reserve)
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
                limit: RateLimitKind::Auth,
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
                limit: RateLimitKind::Auth,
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
                limit: RateLimitKind::Auth,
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
        self.rate_limiter.acquire(request.limit).await;
        let token = self.active_token();
        let context = TransportContext {
            credentials: self.credentials.as_ref(),
            endpoints: &self.endpoints,
            http: &self.http,
            response_limit: self.response_limit,
            clock: self.clock.as_ref(),
            nonce_source: self.nonce_source.as_ref(),
            access_token: token.as_ref().map(ExposeSecret::expose_secret),
        };
        execute_signed(&context, request).await
    }

    fn active_token(&self) -> Option<SecretString> {
        self.token
            .lock()
            .as_ref()
            .map(|token| SecretString::from(token.expose_sensitive_token().to_owned()))
    }
}
