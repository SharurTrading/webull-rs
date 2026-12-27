// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Authenticated client operations and token lifecycle.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use http::Method;
use parking_lot::Mutex;
use secrecy::{ExposeSecret, SecretString};
use tokio::sync::{Notify, watch};
use zeroize::Zeroizing;

use crate::{
    auth::{
        self, AccessToken, ApiConfig, Authentication, Credentials, SignatureAlgorithm, TokenStatus,
    },
    client::{
        builder::ClientBuilder,
        transport::{
            AdmissionClass, HttpClient, SignedRequest, SignedResponse, TransportContext,
            execute_signed, format_timestamp, insert_header, rate_limit_error,
        },
    },
    core::{
        AddressResolver, Clock, ConfigurationError, DecodeFailure, Endpoints, Error,
        RateLimitExceeded, RateLimitKind, RateLimiter, RatePermit,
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
    authorized: Option<Arc<ProductAuthorization>>,
    pending_existing: Option<SecretString>,
    authentication: AuthenticationState,
}

/// One successful authentication observation. The shared allocation is also
/// the identity of this authority, even when the provider requires no token.
pub(crate) struct ProductAuthorization {
    token: Option<Arc<AccessToken>>,
}

enum RequestAuthority<'a, 'state> {
    Authentication(Option<&'a AuthenticationAttempt<'state>>),
    Product {
        authorization: Arc<ProductAuthorization>,
        stream_control_allowed: Option<&'a watch::Receiver<bool>>,
    },
}

/// Route metadata selected by the owning product module. It is never exposed
/// as a general-purpose public request interface.
pub(crate) struct MutationRoute {
    pub(crate) operation: &'static str,
    pub(crate) path: &'static str,
    pub(crate) version: &'static str,
    pub(crate) extra_headers: &'static [(&'static str, &'static str)],
}

#[derive(Default)]
enum AuthenticationState {
    #[default]
    Idle,
    Active(Arc<Notify>),
    Superseded,
}

impl TokenState {
    pub(super) fn with_pending_existing(existing: Option<SecretString>) -> Self {
        Self {
            authorized: None,
            pending_existing: existing,
            authentication: AuthenticationState::Idle,
        }
    }

    fn clear_tokens(&mut self) {
        self.authorized = None;
        self.pending_existing = None;
    }

    fn installed(&self) -> Option<&Arc<AccessToken>> {
        self.authorized.as_ref()?.token.as_ref()
    }
}

/// Claims the token lifecycle for one authentication future. No lock guard
/// survives an await; dropping the future releases its claim.
struct AuthenticationAttempt<'a> {
    state: &'a Mutex<TokenState>,
    superseded: Arc<Notify>,
}

#[derive(Debug, Eq, PartialEq)]
enum VerificationWait {
    Ready,
    DeadlineElapsed,
    Superseded,
}

impl<'a> AuthenticationAttempt<'a> {
    fn begin(state: &'a Mutex<TokenState>) -> Result<Self, Error> {
        let mut tokens = state.lock();
        if !matches!(tokens.authentication, AuthenticationState::Idle) {
            return Err(Error::AuthenticationInProgress);
        }
        let superseded = Arc::new(Notify::new());
        tokens.authentication = AuthenticationState::Active(Arc::clone(&superseded));
        Ok(Self { state, superseded })
    }

    fn is_superseded(&self) -> bool {
        matches!(
            self.state.lock().authentication,
            AuthenticationState::Superseded
        )
    }

    fn observe(&self, token: &AccessToken, now: jiff::Timestamp) -> bool {
        let mut state = self.state.lock();
        if matches!(state.authentication, AuthenticationState::Superseded) {
            return false;
        }
        if !token.is_usable_at(now)
            && state.installed().is_some_and(|installed| {
                installed.expose_sensitive_token() == token.expose_sensitive_token()
            })
        {
            state.authorized = None;
        }
        true
    }

    async fn wait_for_check(
        &self,
        deadline: tokio::time::Instant,
        interval: Duration,
    ) -> VerificationWait {
        let now = tokio::time::Instant::now();
        if self.is_superseded() {
            return VerificationWait::Superseded;
        }
        if now >= deadline {
            return VerificationWait::DeadlineElapsed;
        }
        let remaining = deadline.saturating_duration_since(now);
        tokio::select! {
            () = tokio::time::sleep(interval.min(remaining)) => {}
            () = self.superseded.notified() => {}
        }
        if self.is_superseded() {
            VerificationWait::Superseded
        } else if tokio::time::Instant::now() >= deadline {
            VerificationWait::DeadlineElapsed
        } else {
            VerificationWait::Ready
        }
    }

    fn complete(&self, token: Option<AccessToken>) -> Result<Authentication, Error> {
        let mut state = self.state.lock();
        if matches!(state.authentication, AuthenticationState::Superseded) {
            return Err(Error::AuthenticationSuperseded { token });
        }
        state.clear_tokens();
        if let Some(token) = token {
            state.authorized = Some(Arc::new(ProductAuthorization {
                token: Some(Arc::new(token.clone())),
            }));
            Ok(Authentication::Token(token))
        } else {
            state.authorized = Some(Arc::new(ProductAuthorization { token: None }));
            Ok(Authentication::TokenNotRequired)
        }
    }
}

impl Drop for AuthenticationAttempt<'_> {
    fn drop(&mut self) {
        let mut state = self.state.lock();
        state.authentication = AuthenticationState::Idle;
    }
}

/// Async Webull `OpenAPI` client.
///
/// Clones share the HTTP client, its one idle transport slot, the token lifecycle
/// state (installed token and pending reuse hint), and the rate-limit budgets.
/// The caller owns the Tokio runtime, including its I/O and time drivers.
/// Each REST request exclusively drives its HTTP/1 connection. A clean,
/// fully flushed connection may return to the idle slot for reuse in the same
/// runtime until 15 seconds of idle age. Concurrent requests can establish
/// separate connections. No automatic retry or background connection task runs.
/// Remote hostname resolution is explicitly supplied by the caller.
///
/// Rate admission is awaited before a request is signed, so the request
/// timestamp and signature are produced after the queue wait and connection
/// preparation. Admission is
/// bounded by the configured admission timeout (by default the request
/// timeout). A refused admission or queued deadline expiry returns
/// [`Error::RateLimitExceeded`] with the operation, category, reason, and
/// advisory retry delay; that request is neither signed nor sent. A permit
/// refused at commit after rechecking its deadline, capacity, and provider
/// cooldown may follow signing and header construction. The refused request
/// is never sent and consumes no capacity. A successful commit re-anchors the
/// rolling window at the commit instant. The admission permit is held through
/// the token expiry checks, signing, and header construction, is refunded if any local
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
/// Clients targeting the same REST origin share process-wide attempt history
/// and provider cooldown evidence. Built-in test and production services have
/// separate origins. Regional limits and explicit rate or reserve settings
/// retain their own policy. A
/// caller can select a separate limiter using [`ClientBuilder::rate_limiter`].
/// Loopback fixtures use independent admission pools by default.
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
/// Config and token requests use ordinary admission. Exit-class admission
/// may use reserve-protected order-mutation capacity for cancellation or an
/// explicitly caller-designated closing order.
///
/// # Cancellation
///
/// Dropping a request future cancels only the local attempt. A request that
/// already reached the provider may still have taken effect; callers resolve
/// that ambiguity with venue reads. Dropping a request before its admission is
/// committed refunds the uncommitted permit; dropping it after commit consumes
/// the admitted slot. Dropping [`Client::authenticate`] cancels the local wait
/// and installs no new token; a token created before cancellation is not
/// returned. After token creation, a failed check request or a pending wait
/// timeout returns the created token in [`Error::TokenCheckFailed`] or
/// [`Error::TokenWaitTimeout`] instead of dropping it; those error paths do
/// not install it, but the caller can supply it through
/// [`ClientBuilder::existing_access_token`] on a later attempt.
#[derive(Clone)]
pub struct Client {
    pub(super) credentials: Arc<Credentials>,
    pub(super) endpoints: Endpoints,
    pub(super) signature_algorithm: SignatureAlgorithm,
    pub(super) http: HttpClient,
    pub(super) resolver: Option<Arc<dyn AddressResolver>>,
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

    pub(crate) fn resolver(&self) -> Option<&dyn AddressResolver> {
        self.resolver.as_deref()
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
            .installed()
            .map(|token| token.status().clone())
    }

    /// Removes the installed token, authentication authority, and any pending
    /// existing-token hint as one observation.
    ///
    /// A request still waiting for rate admission reads token state after
    /// admission, so it observes the cleared state and does not send the
    /// removed token. A request that already committed its outbound attempt
    /// may still complete using the authority it observed. An in-progress authentication is marked
    /// superseded and cannot install a late token.
    pub fn clear_access_token(&self) {
        let superseded = {
            let mut state = self.token_state.lock();
            state.clear_tokens();
            if let AuthenticationState::Active(notify) = &state.authentication {
                let notify = Arc::clone(notify);
                state.authentication = AuthenticationState::Superseded;
                Some(notify)
            } else {
                None
            }
        };
        if let Some(notify) = superseded {
            notify.notify_one();
        }
    }

    /// Replaces the order-mutation exit reserve on this client's shared limiter.
    ///
    /// Ordinary order-mutation requests stop below
    /// `order_mutation.max_requests() - reserve`; exit-class requests may use
    /// the full order-mutation limit. Exit-class admission is reserved for
    /// cancel and caller-designated close order operations; config and
    /// token requests are ordinary. Zero releases the reserve. Every clone and
    /// every independently built client sharing the limiter observes the
    /// latest replacement, and waiting ordinary requests are rechecked
    /// immediately.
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
    /// and sends nothing. A permit refused at commit may follow signing, but
    /// the request is never sent and the refused commit consumes no capacity.
    /// A successful commit re-anchors the rolling window at the commit instant.
    /// Any local pre-send failure refunds the admission.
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
        self.config_request(None).await
    }

    async fn config_request(
        &self,
        attempt: Option<&AuthenticationAttempt<'_>>,
    ) -> Result<ApiConfig, Error> {
        let query = BTreeMap::new();
        let body = self
            .send_signed(
                SignedRequest {
                    guard: None,
                    operation: OPERATION_CONFIG,
                    admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
                    method: Method::GET,
                    path: "/openapi/config",
                    version: API_VERSION,
                    query: &query,
                    body: None,
                    extra_headers: &[],
                    retain_failure_body: false,
                },
                None,
                RequestAuthority::Authentication(attempt),
            )
            .await?;
        body.decode(auth::decode_config)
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
    /// # Cancellation and recovery
    ///
    /// Dropping the future stops the local wait, installs no new token, and is
    /// not automatically retried; a token created before cancellation is not
    /// returned. If a post-create check request fails, the error is
    /// [`Error::TokenCheckFailed`], carrying the created token and the check
    /// failure as its source; if the wait deadline passes while verification is
    /// pending, the error is [`Error::TokenWaitTimeout`], carrying the created
    /// token and last observed status. Neither error path installs the token on
    /// this client. A caller that receives the token can supply it through
    /// [`ClientBuilder::existing_access_token`] on a later attempt without
    /// starting another 2FA flow.
    ///
    /// # Ordering and rate admission
    ///
    /// Each config, create, and check request awaits ordinary admission in the
    /// shared `Auth` rate budget before it is signed. Each request's admission
    /// is bounded by the configured admission timeout; a refusal or queued
    /// deadline expiry returns [`Error::RateLimitExceeded`] and that request is
    /// neither signed nor sent. A permit refused at commit may follow signing,
    /// but the request is never sent and the refused commit consumes no
    /// capacity. A successful commit re-anchors the rolling window at the
    /// commit instant.
    /// Any local pre-send failure refunds the admission, so the shared budget
    /// is consumed only by requests
    /// that reached the send point. The installed token's expiry is
    /// checked after admission and again immediately before each send; an
    /// expired token returns [`Error::TokenExpired`] with the admission
    /// refunded and the request is not sent. The token wait deadline is
    /// computed on the Tokio monotonic clock before the create-token request is
    /// sent, so create-request latency counts against the configured wait; it
    /// uses the Tokio timer, which requires the caller's Tokio runtime. A wait
    /// timeout that cannot be represented is rejected by
    /// [`ClientBuilder::build`] and checked before that create request.
    /// Only one authentication flow can be active across client clones.
    /// Concurrent attempts return [`Error::AuthenticationInProgress`] before
    /// sending anything. Clearing the token during authentication supersedes
    /// that flow and prevents a late token installation.
    ///
    /// # Errors
    ///
    /// Returns an error for configuration, rate admission, transport, HTTP,
    /// size-bound, or decode failures; when a response body cannot be read
    /// ([`Error::HttpBodyUnreadable`]); when the token status is invalid or
    /// unrecognized; when a `NORMAL` token is already expired at the client
    /// clock; when an installed token expires before a send; when a post-create
    /// check request fails ([`Error::TokenCheckFailed`], carrying the created
    /// token and the check failure as its source); or when verification does
    /// not complete before the configured wait timeout
    /// ([`Error::TokenWaitTimeout`], carrying the created token and last
    /// observed status). Concurrent attempts return
    /// [`Error::AuthenticationInProgress`], and a flow superseded by
    /// [`Self::clear_access_token`] returns [`Error::AuthenticationSuperseded`]
    /// if it observes the supersession before completing. An unrepresentable
    /// token wait timeout is rejected by [`ClientBuilder::build`] and checked
    /// before the create request.
    pub async fn authenticate(&self) -> Result<Authentication, Error> {
        let attempt = AuthenticationAttempt::begin(&self.token_state)?;
        self.discard_expired_installed_token();
        let config = self.config_request(Some(&attempt)).await?;
        if !config.token_check_enabled {
            return attempt.complete(None);
        }
        if attempt.is_superseded() {
            return Err(Error::AuthenticationSuperseded { token: None });
        }

        let deadline = tokio::time::Instant::now()
            .checked_add(self.token_wait_timeout)
            .ok_or(Error::Configuration(
                ConfigurationError::InvalidTokenWaitDuration,
            ))?;
        let mut token = {
            // The reuse hint holds a secret copy. Keep it alive only for the
            // create request that consumes it, not across the polling loop.
            let existing = self.existing_token_for_create();
            self.create_token_request(existing.as_ref().map(ExposeSecret::expose_secret), &attempt)
                .await?
        };

        loop {
            let now = self.clock.now();
            if !attempt.observe(&token, now) {
                return Err(Error::AuthenticationSuperseded { token: Some(token) });
            }
            match token.status() {
                TokenStatus::Normal => {
                    if !token.is_usable_at(now) {
                        return Err(Error::TokenExpired {
                            status: token.status().clone(),
                            expires_at: token.expires_at(),
                            now,
                        });
                    }
                    return attempt.complete(Some(token));
                }
                TokenStatus::Pending => {}
                status => {
                    return Err(Error::TokenNotUsable {
                        status: status.clone(),
                    });
                }
            }

            match attempt
                .wait_for_check(deadline, self.token_poll_interval)
                .await
            {
                VerificationWait::Ready => {}
                VerificationWait::DeadlineElapsed => {
                    return Err(Error::TokenWaitTimeout {
                        timeout: self.token_wait_timeout,
                        last_status: token.status().clone(),
                        token,
                    });
                }
                VerificationWait::Superseded => {
                    return Err(Error::AuthenticationSuperseded { token: Some(token) });
                }
            }
            let next = tokio::time::timeout_at(
                deadline,
                self.check_token_request(&token, deadline, &attempt),
            )
            .await;
            token = match next {
                Ok(Ok(next)) => {
                    if tokio::time::Instant::now() >= deadline {
                        if !attempt.observe(&next, self.clock.now()) {
                            return Err(Error::AuthenticationSuperseded { token: Some(next) });
                        }
                        return Err(Error::TokenWaitTimeout {
                            timeout: self.token_wait_timeout,
                            last_status: next.status().clone(),
                            token: next,
                        });
                    }
                    next
                }
                Ok(Err(Error::AuthenticationSuperseded { .. })) => {
                    return Err(Error::AuthenticationSuperseded { token: Some(token) });
                }
                Ok(Err(source)) => {
                    return Err(Error::TokenCheckFailed {
                        token,
                        source: Box::new(source),
                    });
                }
                Err(_) => {
                    return Err(Error::TokenWaitTimeout {
                        timeout: self.token_wait_timeout,
                        last_status: token.status().clone(),
                        token,
                    });
                }
            };
        }
    }

    async fn create_token_request(
        &self,
        existing: Option<&str>,
        attempt: &AuthenticationAttempt<'_>,
    ) -> Result<AccessToken, Error> {
        let query = BTreeMap::new();
        let body = auth::encode_token_request(OPERATION_CREATE_TOKEN, existing)?;
        let response = self
            .send_signed(
                SignedRequest {
                    guard: None,
                    operation: OPERATION_CREATE_TOKEN,
                    admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
                    method: Method::POST,
                    path: "/auth/tokens/create",
                    version: API_VERSION,
                    query: &query,
                    body: Some(body),
                    extra_headers: &[],
                    retain_failure_body: false,
                },
                None,
                RequestAuthority::Authentication(Some(attempt)),
            )
            .await?;
        response.decode(auth::decode_token)
    }

    async fn check_token_request(
        &self,
        token: &AccessToken,
        deadline: tokio::time::Instant,
        attempt: &AuthenticationAttempt<'_>,
    ) -> Result<AccessToken, Error> {
        let query = BTreeMap::new();
        let body = auth::encode_token_request(
            OPERATION_CHECK_TOKEN,
            Some(token.expose_sensitive_token()),
        )?;
        let response = self
            .send_signed(
                SignedRequest {
                    guard: None,
                    operation: OPERATION_CHECK_TOKEN,
                    admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
                    method: Method::POST,
                    path: "/auth/tokens/check",
                    version: API_VERSION,
                    query: &query,
                    body: Some(body),
                    extra_headers: &[],
                    retain_failure_body: false,
                },
                Some(deadline),
                RequestAuthority::Authentication(Some(attempt)),
            )
            .await?;
        // The check route reports the status of the supplied token. A response
        // naming a different token is not evidence that the queried token is
        // verified. Preserve the original token in the caller's check error.
        response.decode(|operation, body| {
            let next = auth::decode_token(operation, body)?;
            if next.expose_sensitive_token() != token.expose_sensitive_token() {
                return Err(Error::Decode {
                    operation,
                    failure: DecodeFailure::InvalidField("token"),
                });
            }
            Ok(next)
        })
    }

    fn discard_expired_installed_token(&self) {
        let now = self.clock.now();
        let mut state = self.token_state.lock();
        let expired = state
            .installed()
            .is_some_and(|token| !token.is_usable_at(now));
        if expired {
            state.authorized = None;
        }
    }

    fn existing_token_for_create(&self) -> Option<SecretString> {
        let state = self.token_state.lock();
        if let Some(token) = state.installed() {
            return Some(SecretString::from(
                token.expose_sensitive_token().to_owned(),
            ));
        }
        state.pending_existing.clone()
    }

    fn check_request_authority(&self, authority: &RequestAuthority<'_, '_>) -> Result<(), Error> {
        match authority {
            RequestAuthority::Authentication(attempt) => {
                if attempt.is_some_and(AuthenticationAttempt::is_superseded) {
                    Err(Error::AuthenticationSuperseded { token: None })
                } else {
                    Ok(())
                }
            }
            RequestAuthority::Product {
                authorization,
                stream_control_allowed,
            } => {
                if stream_control_allowed.is_some_and(|allowed| !*allowed.borrow()) {
                    return Err(Error::StreamGenerationClosed);
                }
                let state = self.token_state.lock();
                if state
                    .authorized
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, authorization))
                {
                    Ok(())
                } else {
                    Err(Error::AuthenticationRequired)
                }
            }
        }
    }

    async fn send_signed(
        &self,
        request: SignedRequest<'_>,
        operation_deadline: Option<tokio::time::Instant>,
        authority: RequestAuthority<'_, '_>,
    ) -> Result<SignedResponse, Error> {
        let deadline = tokio::time::Instant::now()
            .checked_add(self.admission_timeout)
            .ok_or(Error::Configuration(
                ConfigurationError::InvalidAdmissionTimeout,
            ))?;
        let deadline = operation_deadline.map_or(deadline, |operation| deadline.min(operation));
        let attempt = match &authority {
            RequestAuthority::Authentication(attempt) => *attempt,
            RequestAuthority::Product { .. } => None,
        };
        let check_authority = || self.check_request_authority(&authority);
        check_authority()?;
        let admission = acquire_admission(&self.rate_limiter, request.admission, deadline);
        let permit = if let Some(attempt) = attempt {
            tokio::select! {
                result = admission => result,
                () = attempt.superseded.notified() => {
                    return Err(Error::AuthenticationSuperseded { token: None });
                }
            }
        } else if let RequestAuthority::Product {
            stream_control_allowed: Some(allowed),
            ..
        } = &authority
        {
            let mut allowed = (*allowed).clone();
            tokio::select! {
                result = admission => result,
                _ = allowed.wait_for(|allowed| !*allowed) => {
                    return Err(Error::StreamGenerationClosed);
                }
            }
        } else {
            admission.await
        };
        check_authority()?;
        let permit = permit.map_err(|refused| rate_limit_error(request.operation, refused))?;
        let token = match &authority {
            RequestAuthority::Authentication(_) => self.active_token()?,
            RequestAuthority::Product { authorization, .. } => {
                let token = authorization.token.clone();
                if let Some(token) = &token {
                    self.check_token_expiry(token)?;
                }
                token
            }
        };
        let pre_send_authority = || {
            check_authority()?;
            if matches!(&authority, RequestAuthority::Authentication(_))
                && let Some(observed) = &token
                && !self
                    .token_state
                    .lock()
                    .installed()
                    .is_some_and(|current| Arc::ptr_eq(current, observed))
            {
                return Err(Error::AuthenticationSuperseded { token: None });
            }
            Ok(())
        };
        let context = TransportContext {
            credentials: self.credentials.as_ref(),
            endpoints: &self.endpoints,
            signature_algorithm: self.signature_algorithm,
            http: &self.http,
            resolver: self.resolver(),
            response_limit: self.response_limit,
            clock: self.clock.as_ref(),
            nonce_source: self.nonce_source.as_ref(),
            access_token: token.as_deref(),
            rate_limiter: &self.rate_limiter,
            pre_send_authority: Some(&pre_send_authority),
            extra_headers: request.extra_headers,
            retain_failure_body: request.retain_failure_body,
        };
        execute_signed(&context, request, permit).await
    }

    fn active_token(&self) -> Result<Option<Arc<AccessToken>>, Error> {
        let token = self.token_state.lock().installed().map(Arc::clone);
        let Some(token) = token else {
            return Ok(None);
        };
        self.check_token_expiry(&token)?;
        Ok(Some(token))
    }

    fn check_token_expiry(&self, token: &AccessToken) -> Result<(), Error> {
        let now = self.clock.now();
        if !token.is_usable_at(now) {
            return Err(Error::TokenExpired {
                status: token.status().clone(),
                expires_at: token.expires_at(),
                now,
            });
        }
        Ok(())
    }

    fn product_authorization(&self) -> Result<Arc<ProductAuthorization>, Error> {
        let authorization = self
            .token_state
            .lock()
            .authorized
            .clone()
            .ok_or(Error::AuthenticationRequired)?;
        if let Some(token) = &authorization.token {
            self.check_token_expiry(token)?;
        }
        Ok(authorization)
    }

    pub(crate) fn event_authority(&self) -> Result<Arc<ProductAuthorization>, Error> {
        self.product_authorization()
    }

    pub(crate) fn check_event_authority(
        &self,
        observed: &Arc<ProductAuthorization>,
    ) -> Result<(), Error> {
        let current = self.product_authorization()?;
        if Arc::ptr_eq(&current, observed) {
            Ok(())
        } else {
            Err(Error::AuthenticationRequired)
        }
    }

    pub(crate) fn event_app_key(&self) -> Result<&str, Error> {
        self.stream_app_key()
    }

    pub(crate) fn event_clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    pub(crate) fn event_headers(
        &self,
        body: &[u8],
        timestamp: jiff::Timestamp,
        sse: bool,
    ) -> Result<http::HeaderMap, Error> {
        use http::header::{self, HeaderName};

        let _authorization = self.product_authorization()?;
        let timestamp = format_timestamp(timestamp)?;
        let nonce = (self.nonce_source)()?;
        if nonce.is_empty() || nonce.bytes().any(|byte| !(0x21..=0x7e).contains(&byte)) {
            return Err(Error::Validation(crate::ValidationError::Nonce));
        }
        let signature = auth::sign_event_body(
            &self.credentials,
            body,
            &timestamp,
            &nonce,
            self.signature_algorithm,
        )?;
        let mut headers = http::HeaderMap::new();
        for (name, value, sensitive) in [
            (auth::HEADER_APP_KEY, self.credentials.app_key(), true),
            (auth::HEADER_TIMESTAMP, timestamp.as_str(), false),
            (
                auth::HEADER_SIGNATURE_ALGORITHM,
                self.signature_algorithm.header(),
                false,
            ),
            (
                auth::HEADER_SIGNATURE_VERSION,
                auth::SIGNATURE_VERSION,
                false,
            ),
            (auth::HEADER_NONCE, nonce.as_str(), false),
            ("x-signature", signature.as_str(), true),
        ] {
            insert_header(
                &mut headers,
                HeaderName::from_static(name),
                value,
                sensitive,
            )?;
        }
        if sse {
            let request_id = (self.nonce_source)()?;
            if request_id.is_empty()
                || request_id
                    .bytes()
                    .any(|byte| !(0x21..=0x7e).contains(&byte))
            {
                return Err(Error::Validation(crate::ValidationError::Nonce));
            }
            insert_header(
                &mut headers,
                HeaderName::from_static("x-request-id"),
                &request_id,
                false,
            )?;
            insert_header(
                &mut headers,
                header::CONTENT_TYPE,
                "application/json",
                false,
            )?;
            insert_header(&mut headers, header::ACCEPT, "text/event-stream", false)?;
        } else {
            insert_header(
                &mut headers,
                header::CONTENT_TYPE,
                "application/grpc",
                false,
            )?;
            insert_header(&mut headers, header::TE, "trailers", false)?;
        }
        Ok(headers)
    }

    async fn product_request<T>(
        &self,
        request: SignedRequest<'_>,
        decoder: impl FnOnce(&'static str, &[u8]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let authorization = self.product_authorization()?;
        self.send_signed(
            request,
            None,
            RequestAuthority::Product {
                authorization,
                stream_control_allowed: None,
            },
        )
        .await?
        .decode(decoder)
    }

    pub(crate) async fn market_data_get<T>(
        &self,
        operation: &'static str,
        path: &'static str,
        version: &'static str,
        query: &BTreeMap<String, Vec<String>>,
        decoder: impl FnOnce(&'static str, &[u8]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.product_request(
            SignedRequest {
                guard: None,
                operation,
                admission: AdmissionClass::Ordinary(RateLimitKind::MarketData),
                method: Method::GET,
                path,
                version,
                query,
                body: None,
                extra_headers: &[],
                retain_failure_body: false,
            },
            decoder,
        )
        .await
    }

    pub(crate) async fn trading_get<T>(
        &self,
        operation: &'static str,
        path: &'static str,
        version: &'static str,
        kind: RateLimitKind,
        query: &BTreeMap<String, Vec<String>>,
        decoder: impl FnOnce(&'static str, &[u8]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.product_request(
            SignedRequest {
                guard: None,
                operation,
                admission: AdmissionClass::Ordinary(kind),
                method: Method::GET,
                path,
                version,
                query,
                body: None,
                extra_headers: &[],
                retain_failure_body: false,
            },
            decoder,
        )
        .await
    }

    pub(crate) async fn trading_post<T>(
        &self,
        operation: &'static str,
        path: &'static str,
        version: &'static str,
        admission: AdmissionClass,
        body: Zeroizing<Vec<u8>>,
        decoder: impl FnOnce(&'static str, &[u8]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.product_request(
            SignedRequest {
                guard: None,
                operation,
                admission,
                method: Method::POST,
                path,
                version,
                query: &BTreeMap::new(),
                body: Some(body),
                extra_headers: &[],
                retain_failure_body: false,
            },
            decoder,
        )
        .await
    }

    pub(crate) async fn trading_mutation_post(
        &self,
        route: MutationRoute,
        admission: AdmissionClass,
        body: Zeroizing<Vec<u8>>,
        guard: impl FnOnce() -> bool + Send,
    ) -> Result<SignedResponse, Error> {
        let authorization = self.product_authorization()?;
        self.send_signed(
            SignedRequest {
                guard: Some(Box::new(move || {
                    guard().then_some(()).ok_or(Error::OrderGuardRefused)
                })),
                operation: route.operation,
                admission,
                method: Method::POST,
                path: route.path,
                version: route.version,
                extra_headers: route.extra_headers,
                retain_failure_body: true,
                query: &BTreeMap::new(),
                body: Some(body),
            },
            None,
            RequestAuthority::Product {
                authorization,
                stream_control_allowed: None,
            },
        )
        .await
    }

    pub(crate) async fn market_data_post<T>(
        &self,
        operation: &'static str,
        path: &'static str,
        version: &'static str,
        body: Zeroizing<Vec<u8>>,
        decoder: impl FnOnce(&'static str, &[u8]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.product_request(
            SignedRequest {
                guard: None,
                operation,
                admission: AdmissionClass::Ordinary(RateLimitKind::MarketData),
                method: Method::POST,
                path,
                version,
                query: &BTreeMap::new(),
                body: Some(body),
                extra_headers: &[],
                retain_failure_body: false,
            },
            decoder,
        )
        .await
    }

    pub(crate) fn stream_app_key(&self) -> Result<&str, Error> {
        self.product_authorization()?;
        Ok(self.credentials.app_key())
    }

    pub(crate) async fn stream_subscriptions_post(
        &self,
        operation: &'static str,
        path: &'static str,
        body: Zeroizing<Vec<u8>>,
        stream_control_allowed: &watch::Receiver<bool>,
    ) -> Result<(), Error> {
        let authorization = self.product_authorization()?;
        self.send_signed(
            SignedRequest {
                guard: None,
                operation,
                admission: AdmissionClass::Ordinary(RateLimitKind::MarketStreaming),
                method: Method::POST,
                path,
                version: API_VERSION,
                query: &BTreeMap::new(),
                body: Some(body),
                extra_headers: &[],
                retain_failure_body: false,
            },
            None,
            RequestAuthority::Product {
                authorization,
                stream_control_allowed: Some(stream_control_allowed),
            },
        )
        .await?
        .decode(|_, _| Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::*;
    use crate::core::{Environment, RateLimit, RateLimitConfig, Region};

    #[tokio::test(start_paused = true)]
    async fn verification_wait_refuses_late_poll_at_deadline() {
        let state = Mutex::new(TokenState::default());
        let attempt = AuthenticationAttempt::begin(&state)
            .unwrap_or_else(|error| panic!("fixture authentication: {error}"));
        let deadline = Instant::now() + Duration::from_secs(5);
        let outcome = attempt
            .wait_for_check(deadline, Duration::from_secs(10))
            .await;
        assert_eq!(outcome, VerificationWait::DeadlineElapsed);
        assert_eq!(Instant::now(), deadline);
    }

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
    fn builder_uses_declared_regional_limits_for_explicit_fixture_endpoints() {
        let endpoints =
            Endpoints::custom_for_region(Region::Eu, Environment::Test, "http://127.0.0.1:8080/")
                .unwrap_or_else(|error| panic!("regional fixture must build: {error}"));
        let client = client_with_endpoints(endpoints);
        assert_eq!(
            client.rate_limiter.config(),
            RateLimitConfig::for_region(Region::Eu, Environment::Test)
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
