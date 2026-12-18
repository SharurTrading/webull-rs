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
        transport::{
            AdmissionClass, SignedRequest, TransportContext, execute_signed, rate_limit_error,
        },
    },
    core::{
        Clock, ConfigurationError, Endpoints, Error, RateLimitExceeded, RateLimitKind, RateLimiter,
        RatePermit,
    },
};

const API_VERSION: &str = "v3";
const OPERATION_CONFIG: &str = "config";
const OPERATION_CREATE_TOKEN: &str = "create_token";
const OPERATION_CHECK_TOKEN: &str = "check_token";

async fn acquire_admission(
    limiter: &RateLimiter,
    admission: AdmissionClass,
    deadline: tokio::time::Instant,
) -> Result<RatePermit, RateLimitExceeded> {
    match admission {
        AdmissionClass::Ordinary(kind) => limiter.acquire_until(kind, deadline).await,
        AdmissionClass::Exit => limiter.acquire_exit_until(deadline).await,
    }
}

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
/// timestamp and signature are produced after any queue wait. Admission is
/// bounded by the configured admission timeout (by default the request
/// timeout). A refused admission or queued deadline expiry returns
/// [`Error::RateLimitExceeded`] with the operation, category, reason, and
/// advisory retry delay; that request is neither signed nor sent. A permit
/// refused at commit — because its own deadline elapsed or because its window
/// entry aged out and could not be re-admitted (`QueueBusy`/`WindowFull`) — may
/// follow signing and header construction, but it is never sent and consumes
/// no capacity. A successful commit re-anchors the rolling window at the
/// commit instant. The admission permit is held through the token expiry
/// checks, signing, and header construction, is refunded if any local
/// pre-send step fails, and is committed immediately before the outbound send.
///
/// A builder-created limiter uses the documented regional/environment budgets
/// from `docs/rate-limits.md` selected by
/// [`crate::RateLimitConfig::for_region`] when the client's endpoints are
/// built-in. Where the provider does not publish a value, the US default for
/// that environment is used: HK, JP, and ZA production authentication uses the
/// US production authentication limit, and every test environment other than US
/// and EU uses the US test defaults. Custom or unknown endpoints use
/// [`crate::RateLimitConfig::default`], the US production default.
/// [`ClientBuilder::rate_limits`] fully overrides that selection, and a shared
/// limiter installed with
/// [`ClientBuilder::rate_limiter`] owns its own configuration.
///
/// The maximum exit reserve is configured when the client is built. A
/// builder-created limiter defaults to 50 and can be changed with
/// [`ClientBuilder::max_exit_reserve`] or a `RateLimitConfig` supplied to
/// [`ClientBuilder::rate_limits`]; a shared limiter installed with
/// [`ClientBuilder::rate_limiter`] keeps its own configured maximum. The
/// effective maximum is also bounded by the order-mutation request limit: a
/// reserve must be strictly smaller than that limit, so a limit of `N` permits
/// at most `N - 1` reserved requests. [`Client::set_exit_reserve`] enforces
/// those bounds at runtime.
///
/// An installed token's expiry is checked after admission and again
/// immediately before the send. If it has expired, the request returns
/// [`Error::TokenExpired`] with the uncommitted admission refunded and nothing
/// is sent.
///
/// Config and token requests use ordinary admission. Exit-class admission,
/// which may use reserve-protected order-mutation capacity, is reserved for
/// cancel and close order routes when the trading API is added; no such route
/// is exposed yet.
///
/// # Cancellation
///
/// Dropping a request future cancels only the local attempt. A request that
/// already reached the provider may still have taken effect; callers resolve
/// that ambiguity with venue reads. Dropping a request before its admission is
/// committed refunds the uncommitted permit; dropping it after commit consumes
/// the admitted slot. Dropping [`Client::authenticate`] cancels the local wait
/// and installs no new token; a token already created at the provider is not
/// returned and can be supplied through
/// [`ClientBuilder::existing_access_token`] on a later attempt.
#[derive(Clone)]
pub struct Client {
    pub(super) credentials: Arc<Credentials>,
    pub(super) endpoints: Endpoints,
    pub(super) http: reqwest::Client,
    pub(super) admission_timeout: Duration,
    pub(super) response_limit: usize,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) nonce_source: Arc<dyn Fn() -> Result<String, Error> + Send + Sync>,
    pub(super) token_state: Arc<Mutex<TokenState>>,
    pub(super) token_wait_timeout: Duration,
    pub(super) token_poll_interval: Duration,
    pub(super) rate_limiter: RateLimiter,
}

impl Client {
    /// Starts a client builder for the supplied app credentials and one
    /// endpoint deployment.
    ///
    /// The endpoints are required and describe exactly one region/environment
    /// (or one custom/loopback base); there is no default region. The client
    /// takes ownership of the credentials and endpoints; credentials are shared
    /// with client clones and zeroized when the last owner drops.
    pub fn builder(credentials: Credentials, endpoints: Endpoints) -> ClientBuilder {
        ClientBuilder::new(credentials, endpoints)
    }

    /// Returns the configured endpoint deployment, including its built-in
    /// region/environment metadata or custom base URL.
    #[must_use]
    pub fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    /// Returns the installed access token's last observed lifecycle status
    /// without exposing its value.
    ///
    /// `Some(TokenStatus::Normal)` reports the provider status at installation;
    /// it does not by itself prove the token is still unexpired. Signed
    /// requests recheck expiry with the client clock after admission and again
    /// immediately before sending, and return [`Error::TokenExpired`] instead
    /// of sending an expired token.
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
    /// `order_mutation.max_requests() - reserve`; exit-class requests may use
    /// the full order-mutation limit. Exit-class admission is reserved for
    /// cancel and close order routes when the trading API is added; config and
    /// token requests are ordinary. Zero releases the reserve. Every clone
    /// sharing the limiter observes the latest replacement, and waiting
    /// ordinary requests are rechecked immediately.
    ///
    /// The maximum reserve is the one configured on this client's limiter: 50
    /// by default, or the value from [`ClientBuilder::max_exit_reserve`] or a
    /// `RateLimitConfig` supplied to [`ClientBuilder::rate_limits`]. A shared
    /// limiter installed with [`ClientBuilder::rate_limiter`] keeps its own
    /// configured maximum. Runtime changes are validated against that maximum
    /// and the order-mutation request limit; the effective maximum is the
    /// smaller of the configured maximum and one less than the order-mutation
    /// request limit. They never change the maximum or clamp the reserve.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when `reserve` exceeds the limiter's
    /// configured maximum exit reserve (default 50) or is not smaller than the
    /// order-mutation request limit. Invalid changes preserve the current
    /// reserve and all admission state.
    pub fn set_exit_reserve(&self, reserve: usize) -> Result<(), Error> {
        self.rate_limiter.set_exit_reserve(reserve)
    }

    /// Reads `GET /openapi/config`.
    ///
    /// The request is signed with a fresh timestamp and nonce after rate
    /// admission. Admission waits at most the configured admission timeout; a
    /// refusal or queued deadline expiry returns [`Error::RateLimitExceeded`]
    /// and sends nothing. A permit refused at commit — because its own deadline
    /// elapsed or its window entry aged out and could not be re-admitted
    /// (`QueueBusy`/`WindowFull`) — may follow signing, but the request is never
    /// sent and the refused commit consumes no capacity. A successful commit
    /// re-anchors the rolling window at the commit instant. Any local pre-send
    /// failure refunds the admission.
    /// Dropping the future cancels only the local attempt; the client never
    /// retries it.
    ///
    /// # Errors
    ///
    /// Returns an error for configuration, rate admission, transport, HTTP,
    /// size-bound, or decode failures. An installed token is checked after
    /// admission and again immediately before sending; if it has expired the
    /// request returns [`Error::TokenExpired`] with the admission refunded and
    /// nothing is sent. A response whose body cannot be read returns
    /// [`Error::HttpBodyUnreadable`], retaining the HTTP status, request
    /// identifier, and any `Retry-After` timing.
    pub async fn config(&self) -> Result<ApiConfig, Error> {
        let query = BTreeMap::new();
        let body = self
            .send_signed(SignedRequest {
                operation: OPERATION_CONFIG,
                admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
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
    /// Each config, create, and check request awaits ordinary admission in the
    /// shared `Auth` rate budget before it is signed. Each request's admission
    /// is bounded by the configured admission timeout; a refusal or queued
    /// deadline expiry returns [`Error::RateLimitExceeded`] and that request is
    /// neither signed nor sent. A permit refused at commit — because its own
    /// deadline elapsed or its window entry aged out and could not be
    /// re-admitted (`QueueBusy`/`WindowFull`) — may follow signing, but the
    /// request is never sent and the refused commit consumes no capacity. A
    /// successful commit re-anchors the rolling window at the commit instant.
    /// Any local pre-send failure refunds the admission, so the shared budget
    /// is consumed only by requests
    /// that reached the send point. The installed token's expiry is
    /// checked after admission and again immediately before each send; an
    /// expired token returns [`Error::TokenExpired`] with the admission
    /// refunded and the request is not sent. The token wait deadline is
    /// measured on the Tokio monotonic clock and uses the Tokio timer, which
    /// requires the caller's Tokio runtime. Concurrent calls are not coalesced:
    /// each runs its own flow and consumes its own rate budget.
    ///
    /// # Errors
    ///
    /// Returns an error for configuration, rate admission, transport, HTTP,
    /// size-bound, or decode failures; when a response body cannot be read
    /// ([`Error::HttpBodyUnreadable`]); when the token status is invalid or
    /// unrecognized; when a `NORMAL` token is already expired at the client
    /// clock; when an installed token expires before a send; or when
    /// verification does not complete before the configured wait timeout.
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
                admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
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
                admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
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
        let deadline = tokio::time::Instant::now()
            .checked_add(self.admission_timeout)
            .ok_or(Error::Configuration(
                ConfigurationError::InvalidAdmissionTimeout,
            ))?;
        let permit = acquire_admission(&self.rate_limiter, request.admission, deadline)
            .await
            .map_err(|refused| rate_limit_error(request.operation, refused))?;
        let token = self.active_token()?;
        let context = TransportContext {
            credentials: self.credentials.as_ref(),
            endpoints: &self.endpoints,
            http: &self.http,
            response_limit: self.response_limit,
            clock: self.clock.as_ref(),
            nonce_source: self.nonce_source.as_ref(),
            access_token: token.as_deref(),
        };
        execute_signed(&context, request, permit).await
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::*;
    use crate::core::{Environment, RateLimit, RateLimitConfig, Region};

    fn client_with_endpoints(endpoints: Endpoints) -> Client {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        Client::builder(credentials, endpoints)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"))
    }

    #[test]
    fn builder_selects_regional_rate_defaults_for_built_in_endpoints() {
        for (region, environment) in [
            (Region::Hk, Environment::Production),
            (Region::Au, Environment::Production),
            (Region::Us, Environment::Production),
            (Region::Eu, Environment::Production),
            (Region::Us, Environment::Test),
            (Region::Eu, Environment::Test),
        ] {
            let endpoints = Endpoints::new(region, environment)
                .unwrap_or_else(|error| panic!("built-in endpoint must build: {error}"));
            let client = client_with_endpoints(endpoints);
            let expected = RateLimitConfig::for_region(region, environment);
            assert_eq!(
                client.rate_limiter.config(),
                expected,
                "builder must select {region}/{environment} defaults"
            );
        }
        assert_eq!(
            RateLimitConfig::default(),
            RateLimitConfig::for_region(Region::Us, Environment::Production),
            "the default config must be the US production defaults"
        );
    }

    #[test]
    fn builder_uses_us_production_rate_fallback_for_custom_endpoints() {
        let endpoints = Endpoints::custom("https://example.test/")
            .unwrap_or_else(|error| panic!("custom endpoint must build: {error}"));
        let client = client_with_endpoints(endpoints);
        assert_eq!(client.rate_limiter.config(), RateLimitConfig::default());
        assert_eq!(
            client.rate_limiter.config(),
            RateLimitConfig::for_region(Region::Us, Environment::Production)
        );
    }

    #[test]
    fn builder_rate_limits_override_regional_defaults() {
        let endpoints = Endpoints::new(Region::Us, Environment::Production)
            .unwrap_or_else(|error| panic!("built-in endpoint must build: {error}"));
        let override_config = RateLimitConfig::for_region(Region::Eu, Environment::Test);
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let client = Client::builder(credentials, endpoints)
            .rate_limits(override_config)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        assert_eq!(client.rate_limiter.config(), override_config);
        assert_ne!(
            client.rate_limiter.config(),
            RateLimitConfig::for_region(Region::Us, Environment::Production)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn exit_admission_uses_reserved_order_mutation_capacity() {
        let limit = RateLimit::new(2, Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"));
        let config = RateLimitConfig::default()
            .with_order_mutation(limit)
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
            .with_exit_reserve(1)
            .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
        let limiter = RateLimiter::new(config);
        let deadline = Instant::now() + Duration::from_secs(5);

        let ordinary = acquire_admission(
            &limiter,
            AdmissionClass::Ordinary(RateLimitKind::OrderMutation),
            deadline,
        )
        .await
        .unwrap_or_else(|error| panic!("ordinary admission must succeed: {error}"));
        assert_eq!(ordinary.kind(), RateLimitKind::OrderMutation);
        assert!(!ordinary.is_exit());
        ordinary
            .commit()
            .unwrap_or_else(|error| panic!("ordinary permit must commit: {error}"));

        let exit = acquire_admission(&limiter, AdmissionClass::Exit, deadline)
            .await
            .unwrap_or_else(|error| panic!("exit admission must use reserved capacity: {error}"));
        assert_eq!(exit.kind(), RateLimitKind::OrderMutation);
        assert!(exit.is_exit());
        exit.commit()
            .unwrap_or_else(|error| panic!("exit permit must commit: {error}"));
    }
}
