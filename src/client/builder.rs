// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Client construction and configuration.

use std::{sync::Arc, time::Duration};

use parking_lot::Mutex;
use secrecy::{ExposeSecret, SecretString};

use crate::{
    auth::{Credentials, is_valid_token_value},
    client::{
        api::{Client, TokenState},
        transport::{build_http_client, generate_nonce},
    },
    core::{
        Clock, ConfigurationError, Endpoints, Error, RateLimitConfig, RateLimiter, SystemClock,
    },
};

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_RESPONSE_LIMIT: usize = 16 * 1024 * 1024;
const DEFAULT_TOKEN_WAIT_TIMEOUT: Duration = Duration::from_mins(5);
const DEFAULT_TOKEN_POLL_INTERVAL: Duration = Duration::from_secs(5);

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
    rate_limiter: RateLimiter,
}

impl ClientBuilder {
    pub(super) fn new(credentials: Credentials) -> Self {
        Self {
            credentials,
            endpoints: Endpoints::default(),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            response_limit: DEFAULT_RESPONSE_LIMIT,
            clock: Arc::new(SystemClock),
            nonce_source: Arc::new(generate_nonce),
            existing_access_token: None,
            token_wait_timeout: DEFAULT_TOKEN_WAIT_TIMEOUT,
            token_poll_interval: DEFAULT_TOKEN_POLL_INTERVAL,
            rate_limiter: RateLimiter::default(),
        }
    }

    /// Replaces the default Webull Australia production endpoints.
    pub fn endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Sets the per-request HTTP timeout. The default is 15 seconds.
    ///
    /// A zero timeout is rejected by [`ClientBuilder::build`].
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets the maximum response body size in bytes. The default is 16 MiB.
    ///
    /// A zero limit is rejected by [`ClientBuilder::build`].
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
    /// The source must return a fresh non-empty nonce made only of visible
    /// ASCII characters for every request; an invalid nonce is refused with
    /// [`Error::Validation`] before the request is sent. Production callers
    /// should keep the default cryptographic random source.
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
    /// request header until authentication succeeds, and it is zeroized when
    /// dropped.
    ///
    /// [`ClientBuilder::build`] rejects an empty token or one containing
    /// characters outside visible ASCII, because such a token cannot be sent
    /// unchanged as an HTTP header value.
    pub fn existing_access_token(mut self, token: impl Into<String>) -> Self {
        self.existing_access_token = Some(SecretString::from(token.into()));
        self
    }

    /// Sets how long [`Client::authenticate`] waits for a pending token.
    ///
    /// The default is five minutes, matching the provider's verification window.
    /// A zero timeout is rejected by [`ClientBuilder::build`].
    pub fn token_wait_timeout(mut self, timeout: Duration) -> Self {
        self.token_wait_timeout = timeout;
        self
    }

    /// Sets the interval between token status checks while verification is pending.
    ///
    /// The default is five seconds. A zero interval is rejected by
    /// [`ClientBuilder::build`].
    pub fn token_poll_interval(mut self, interval: Duration) -> Self {
        self.token_poll_interval = interval;
        self
    }

    /// Replaces this client's category rate-limit budgets.
    ///
    /// The default uses the documented Webull limits. Clones of the built
    /// client share the resulting limiter. A limiter passed through
    /// [`ClientBuilder::rate_limiter`] is shared explicitly instead.
    pub fn rate_limits(mut self, config: RateLimitConfig) -> Self {
        self.rate_limiter = RateLimiter::new(config);
        self
    }

    /// Uses an existing shared limiter for this client.
    ///
    /// Pass clones of one [`RateLimiter`] to share the provider budgets across
    /// multiple clients and threads.
    pub fn rate_limiter(mut self, rate_limiter: RateLimiter) -> Self {
        self.rate_limiter = rate_limiter;
        self
    }

    /// Builds the client.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when the request timeout, response
    /// limit, token polling interval, or token wait timeout is zero, when a
    /// supplied existing access token is empty or contains characters outside
    /// visible ASCII, or when TLS/HTTP client setup fails.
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
        if let Some(existing) = &self.existing_access_token
            && !is_valid_token_value(existing.expose_secret())
        {
            return Err(Error::Configuration(
                ConfigurationError::InvalidExistingToken,
            ));
        }
        let http = build_http_client(self.request_timeout)?;
        Ok(Client {
            credentials: Arc::new(self.credentials),
            endpoints: self.endpoints,
            http,
            response_limit: self.response_limit,
            clock: self.clock,
            nonce_source: self.nonce_source,
            token_state: Arc::new(Mutex::new(TokenState::with_pending_existing(
                self.existing_access_token,
            ))),
            token_wait_timeout: self.token_wait_timeout,
            token_poll_interval: self.token_poll_interval,
            rate_limiter: self.rate_limiter,
        })
    }
}
