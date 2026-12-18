// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Authenticated client operations and token lifecycle.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use parking_lot::Mutex;
use reqwest::Method;
use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroizing;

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

/// Token lifecycle state guarded by one lock so installing, clearing, and
/// reading the reuse hint are observed atomically.
#[derive(Default)]
pub(super) struct TokenState {
    installed: Option<Arc<AccessToken>>,
    pending_existing: Option<SecretString>,
}

impl TokenState {
    pub(super) fn with_pending_existing(existing: Option<SecretString>) -> Self {
        Self {
            installed: None,
            pending_existing: existing,
        }
    }
}

/// Async Webull `OpenAPI` client.
///
/// Clones share the HTTP connection pool, the token lifecycle state (installed
/// token and pending reuse hint), and the rate-limit budgets. The caller owns
/// the Tokio runtime, including its I/O and time drivers; the client spawns no
/// background tasks and performs no automatic retries, including for
/// money-moving mutations.
///
/// Rate admission is awaited before a request is signed, so the request
/// timestamp and signature are produced after any queue wait. An installed
/// token whose expiry has passed is refused with [`Error::TokenExpired`]
/// after admission rather than sent.
///
/// # Cancellation
///
/// Dropping a request future cancels only the local attempt. A request that
/// already reached the provider may still have taken effect; callers resolve
/// that ambiguity with venue reads. Dropping [`Client::authenticate`] cancels
/// the local wait and installs no new token; a token already created at the
/// provider is not returned and can be supplied through
/// [`ClientBuilder::existing_access_token`] on a later attempt.
#[derive(Clone)]
pub struct Client {
    pub(super) credentials: Arc<Credentials>,
    pub(super) endpoints: Endpoints,
    pub(super) http: reqwest::Client,
    pub(super) response_limit: usize,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) nonce_source: Arc<dyn Fn() -> Result<String, Error> + Send + Sync>,
    pub(super) token_state: Arc<Mutex<TokenState>>,
    pub(super) token_wait_timeout: Duration,
    pub(super) token_poll_interval: Duration,
    pub(super) rate_limiter: RateLimiter,
}

impl Client {
    /// Starts a client builder for the supplied app credentials.
    ///
    /// The client takes ownership of the credentials; they are shared with
    /// client clones and zeroized when the last owner drops.
    pub fn builder(credentials: Credentials) -> ClientBuilder {
        ClientBuilder::new(credentials)
    }

    /// Returns the configured endpoint base URL.
    #[must_use]
    pub fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    /// Returns the installed access token's last observed lifecycle status
    /// without exposing its value.
    ///
    /// `Some(TokenStatus::Normal)` reports the provider status at installation;
    /// it does not by itself prove the token is still unexpired. Signed
    /// requests recheck expiry with the client clock and return
    /// [`Error::TokenExpired`] instead of sending an expired token.
    #[must_use]
    pub fn token_status(&self) -> Option<TokenStatus> {
        self.token_state
            .lock()
            .installed
            .as_ref()
            .map(|token| token.status().clone())
    }

    /// Removes the installed token and any pending existing-token hint as one
    /// observation.
    ///
    /// A request still waiting for rate admission reads token state after
    /// admission, so it observes the cleared state and does not send the
    /// removed token. A request that already read the token state may still
    /// carry the token it observed.
    pub fn clear_access_token(&self) {
        *self.token_state.lock() = TokenState::default();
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
    /// The request is signed with a fresh timestamp and nonce after rate
    /// admission. Dropping the future cancels only the local attempt; the
    /// client never retries it.
    ///
    /// # Errors
    ///
    /// Returns an error for configuration, transport, HTTP, size-bound, or
    /// decode failures. An installed token whose expiry has passed returns
    /// [`Error::TokenExpired`] before a request is sent. A response whose body
    /// cannot be read returns [`Error::HttpBodyUnreadable`], retaining the
    /// HTTP status, request identifier, and any `Retry-After` timing.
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
    /// A `NORMAL` token is installed only when [`AccessToken::is_usable_at`]
    /// holds at the client clock's current instant. An expired `NORMAL` token
    /// is refused with [`Error::TokenExpired`]: the observed provider status is
    /// preserved, the expiry evidence is retained, and no token is installed.
    ///
    /// Before reading `/openapi/config`, an installed token that has already
    /// expired at the client clock is discarded while any pending
    /// [`ClientBuilder::existing_access_token`] hint is preserved. The config
    /// read therefore goes out without the expired token and re-authentication
    /// can create or reuse a usable token. A still-usable installed token is
    /// sent on the config read.
    ///
    /// # Cancellation
    ///
    /// Dropping the future stops the local wait, installs no new token, and is
    /// not automatically retried. A token already created at the provider is
    /// only reusable by the caller supplying it explicitly on a later attempt.
    ///
    /// # Ordering and rate admission
    ///
    /// Each config, create, and check request awaits admission in the shared
    /// `Auth` rate budget before it is signed. The wait deadline is measured on
    /// the Tokio monotonic clock and uses the Tokio timer, which requires the
    /// caller's Tokio runtime. Concurrent calls are not coalesced: each runs
    /// its own flow and consumes its own rate budget.
    ///
    /// # Errors
    ///
    /// Returns an error for configuration, transport, HTTP, size-bound, or
    /// decode failures; when a response body cannot be read
    /// ([`Error::HttpBodyUnreadable`]); when the token status is invalid or
    /// unrecognized; when a `NORMAL` token is already expired at the client
    /// clock; or when verification does not complete before the configured wait
    /// timeout.
    pub async fn authenticate(&self) -> Result<Authentication, Error> {
        self.discard_expired_installed_token();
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
                    let now = self.clock.now();
                    if !token.is_usable_at(now) {
                        return Err(Error::TokenExpired {
                            status: token.status().clone(),
                            expires_at: token.expires_at(),
                            now,
                        });
                    }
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
        let body = auth::encode_token_request(OPERATION_CREATE_TOKEN, existing)?;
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
        let body = auth::encode_token_request(
            OPERATION_CHECK_TOKEN,
            Some(token.expose_sensitive_token()),
        )?;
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

    fn discard_expired_installed_token(&self) {
        let mut state = self.token_state.lock();
        let expired = state
            .installed
            .as_ref()
            .is_some_and(|token| !token.is_usable_at(self.clock.now()));
        if expired {
            state.installed = None;
        }
    }

    fn existing_token_for_create(&self) -> Option<SecretString> {
        let state = self.token_state.lock();
        if let Some(token) = &state.installed {
            return Some(SecretString::from(
                token.expose_sensitive_token().to_owned(),
            ));
        }
        state.pending_existing.clone()
    }

    fn install_token(&self, token: &AccessToken) {
        let mut state = self.token_state.lock();
        state.installed = Some(Arc::new(token.clone()));
        state.pending_existing = None;
    }

    async fn send_signed(&self, request: SignedRequest<'_>) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.rate_limiter.acquire(request.limit).await;
        let token = self.active_token()?;
        let context = TransportContext {
            credentials: self.credentials.as_ref(),
            endpoints: &self.endpoints,
            http: &self.http,
            response_limit: self.response_limit,
            clock: self.clock.as_ref(),
            nonce_source: self.nonce_source.as_ref(),
            access_token: token.as_ref().map(|token| token.expose_sensitive_token()),
        };
        execute_signed(&context, request).await
    }

    fn active_token(&self) -> Result<Option<Arc<AccessToken>>, Error> {
        let state = self.token_state.lock();
        let Some(token) = &state.installed else {
            return Ok(None);
        };
        let now = self.clock.now();
        if !token.is_usable_at(now) {
            return Err(Error::TokenExpired {
                status: token.status().clone(),
                expires_at: token.expires_at(),
                now,
            });
        }
        Ok(Some(Arc::clone(token)))
    }
}
