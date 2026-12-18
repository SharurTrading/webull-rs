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
///
/// Created by [`Client::builder`], which requires both the app credentials and
/// the endpoint deployment (a region/environment pair or a custom/loopback
/// base); there is no default region.
///
/// # Rate limiting
///
/// Unless a shared limiter is installed with [`ClientBuilder::rate_limiter`],
/// [`ClientBuilder::build`] creates a private limiter from the builder's
/// rate-limit config and then applies [`ClientBuilder::max_exit_reserve`] if
/// set. The initial config is selected when the builder is created: built-in
/// endpoints get [`RateLimitConfig::for_region`] for their region/environment;
/// where the provider does not publish a value, the US default for that
/// environment is used: HK, JP, and ZA production authentication uses the US
/// production authentication limit, and every test environment other than US
/// and EU uses the US test defaults. Custom or unknown endpoints get
/// [`RateLimitConfig::default`], which is the US production default.
/// [`ClientBuilder::rate_limits`] is a full override of that selection, while a
/// shared limiter keeps its own configured maximum and is never mutated; calling
/// `rate_limits` replaces a previously installed shared limiter. See
/// `docs/rate-limits.md` for the regional tables and fallback policy.
///
/// The effective maximum exit reserve of a builder-created limiter is bounded
/// by both the configured maximum and the order-mutation request limit: a
/// reserve must be strictly smaller than that limit, so an order-mutation limit
/// of `N` permits at most `N - 1` reserved requests.
#[must_use = "a ClientBuilder does nothing until build is called"]
pub struct ClientBuilder {
    credentials: Credentials,
    endpoints: Endpoints,
    request_timeout: Duration,
    admission_timeout: Option<Duration>,
    response_limit: usize,
    clock: Arc<dyn Clock>,
    nonce_source: Arc<dyn Fn() -> Result<String, Error> + Send + Sync>,
    existing_access_token: Option<SecretString>,
    token_wait_timeout: Duration,
    token_poll_interval: Duration,
    rate_limit_config: RateLimitConfig,
    rate_limiter: Option<RateLimiter>,
    max_exit_reserve: Option<usize>,
}

impl ClientBuilder {
    pub(super) fn new(credentials: Credentials, endpoints: Endpoints) -> Self {
        let rate_limit_config = match (endpoints.region(), endpoints.environment()) {
            (Some(region), Some(environment)) => RateLimitConfig::for_region(region, environment),
            _ => RateLimitConfig::default(),
        };
        Self {
            credentials,
            endpoints,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            admission_timeout: None,
            response_limit: DEFAULT_RESPONSE_LIMIT,
            clock: Arc::new(SystemClock),
            nonce_source: Arc::new(generate_nonce),
            existing_access_token: None,
            token_wait_timeout: DEFAULT_TOKEN_WAIT_TIMEOUT,
            token_poll_interval: DEFAULT_TOKEN_POLL_INTERVAL,
            rate_limit_config,
            rate_limiter: None,
            max_exit_reserve: None,
        }
    }

    /// Sets the per-request HTTP timeout. The default is 15 seconds.
    ///
    /// This also sets the default rate-admission timeout unless
    /// [`ClientBuilder::admission_timeout`] is set explicitly. A zero timeout
    /// is rejected by [`ClientBuilder::build`].
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets how long one signed request may wait for rate admission.
    ///
    /// The default is the configured [`ClientBuilder::request_timeout`]. The
    /// admission deadline bounds both the wait while queued for a rate slot and
    /// any local preparation after the slot is granted. If a permit's own
    /// deadline expires before the outbound send, commit refuses the stale
    /// permit with [`Error::RateLimitExceeded`], refunds its window entry (or
    /// it is already absent), and does not send; the request may already be
    /// signed by then. Commit can also refuse a permit whose window entry aged
    /// out and could not be re-admitted (`QueueBusy`/`WindowFull`), again after
    /// possible local signing, with no request sent and no capacity consumed. A
    /// successful commit re-anchors the rolling window at the commit instant.
    /// The per-request HTTP timeout starts only when the request is sent, so
    /// admission and HTTP timeouts are separately controllable.
    ///
    /// Zero or a duration that cannot be represented on the Tokio monotonic
    /// clock is rejected by [`ClientBuilder::build`].
    pub fn admission_timeout(mut self, timeout: Duration) -> Self {
        self.admission_timeout = Some(timeout);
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

    /// Replaces this client's category rate-limit budgets for the limiter this
    /// builder creates.
    ///
    /// This is a full override of the default selection: without it, built-in
    /// endpoints use [`RateLimitConfig::for_region`] for their
    /// region/environment. Where the provider does not publish a value, the US
    /// default for that environment is used: HK, JP, and ZA production
    /// authentication uses the US production authentication limit, and every
    /// test environment other than US and EU uses the US test defaults. Custom
    /// or unknown endpoints use [`RateLimitConfig::default`], the US production
    /// default. See `docs/rate-limits.md` for the regional tables and fallback
    /// policy. Clones of the built client share the resulting limiter.
    /// Calling this replaces any shared limiter previously installed with
    /// [`ClientBuilder::rate_limiter`]. If [`ClientBuilder::max_exit_reserve`]
    /// was set, that maximum is applied after this config at build; otherwise
    /// the config's own maximum exit reserve (default 50) applies. The
    /// effective maximum exit reserve is also bounded by the order-mutation
    /// request limit (at most `order_mutation.max_requests() - 1`); see
    /// [`ClientBuilder::max_exit_reserve`].
    pub fn rate_limits(mut self, config: RateLimitConfig) -> Self {
        self.rate_limit_config = config;
        self.rate_limiter = None;
        self
    }

    /// Uses an existing shared limiter for this client.
    ///
    /// Pass clones of one [`RateLimiter`] to share the provider budgets across
    /// multiple clients and threads. A shared limiter keeps its own configured
    /// exit-reserve maximum and is never mutated by
    /// [`ClientBuilder::max_exit_reserve`] or [`ClientBuilder::rate_limits`].
    /// This setting takes precedence over `rate_limits` and `max_exit_reserve`;
    /// to use this builder's configuration instead, do not call
    /// `rate_limiter`, or call `rate_limits` after it to replace the shared
    /// limiter.
    pub fn rate_limiter(mut self, rate_limiter: RateLimiter) -> Self {
        self.rate_limiter = Some(rate_limiter);
        self
    }

    /// Sets the maximum exit reserve for the limiter this builder creates.
    ///
    /// The default maximum is the one in the rate-limit config, which is
    /// `RateLimitConfig::default().max_exit_reserve()` (50), including the
    /// regional and default configurations. The value is applied at build
    /// after the rate-limit config (including one supplied by
    /// [`ClientBuilder::rate_limits`]) and validated with
    /// [`RateLimitConfig::with_max_exit_reserve`]. If the configured exit
    /// reserve exceeds this maximum, [`ClientBuilder::build`] fails with
    /// [`Error::Configuration`] and never clamps the reserve. The effective
    /// maximum is additionally bounded by the order-mutation request limit: a
    /// reserve must be strictly smaller than that limit, so a limit of `N`
    /// permits at most `N - 1` reserved requests. This setting does not affect a
    /// shared limiter installed with [`ClientBuilder::rate_limiter`]; such a
    /// limiter keeps its own configured maximum. See `docs/rate-limits.md` for
    /// the regional budgets.
    pub fn max_exit_reserve(mut self, max_exit_reserve: usize) -> Self {
        self.max_exit_reserve = Some(max_exit_reserve);
        self
    }

    /// Builds the client.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when the request timeout, response
    /// limit, token polling interval, or token wait timeout is zero, when the
    /// admission timeout (explicit or defaulted from the request timeout) is
    /// zero or cannot be represented on the monotonic clock, when a supplied
    /// existing access token is empty or contains characters outside visible
    /// ASCII, when the builder-created limiter's configured maximum exit
    /// reserve is below its configured exit reserve, or when TLS/HTTP client
    /// setup fails.
    pub fn build(self) -> Result<Client, Error> {
        if self.request_timeout.is_zero() {
            return Err(Error::Configuration(
                ConfigurationError::InvalidRequestTimeout,
            ));
        }
        let admission_timeout = self.admission_timeout.unwrap_or(self.request_timeout);
        if admission_timeout.is_zero()
            || tokio::time::Instant::now()
                .checked_add(admission_timeout)
                .is_none()
        {
            return Err(Error::Configuration(
                ConfigurationError::InvalidAdmissionTimeout,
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
        let rate_limiter = if let Some(rate_limiter) = self.rate_limiter {
            rate_limiter
        } else {
            let config = match self.max_exit_reserve {
                Some(max_exit_reserve) => self
                    .rate_limit_config
                    .with_max_exit_reserve(max_exit_reserve)?,
                None => self.rate_limit_config,
            };
            RateLimiter::new(config)
        };
        let http = build_http_client(self.request_timeout)?;
        Ok(Client {
            credentials: Arc::new(self.credentials),
            endpoints: self.endpoints,
            http,
            admission_timeout,
            response_limit: self.response_limit,
            clock: self.clock,
            nonce_source: self.nonce_source,
            token_state: Arc::new(Mutex::new(TokenState::with_pending_existing(
                self.existing_access_token,
            ))),
            token_wait_timeout: self.token_wait_timeout,
            token_poll_interval: self.token_poll_interval,
            rate_limiter,
        })
    }
}
