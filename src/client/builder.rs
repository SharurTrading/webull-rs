// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Client construction and configuration.

use std::{sync::Arc, time::Duration};

use parking_lot::Mutex;
use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroizing;

use crate::{
    auth::{Credentials, SignatureAlgorithm, is_valid_token_value},
    client::{
        api::{Client, TokenState},
        transport::{build_http_client, generate_nonce},
    },
    core::{
        AddressResolver, Clock, ConfigurationError, Endpoints, Error, RateLimitConfig, RateLimiter,
        SystemClock,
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
/// Independently built clients targeting the same normalized REST origin
/// share process-wide admission history and provider cooldowns. The built-in
/// production and test environments have distinct origins.
/// Endpoints declaring a region get [`RateLimitConfig::for_region`] for their
/// region/environment; regional aliases of a common origin retain their own
/// budget and exit reserve policy over the shared history.
/// Where the provider does not publish a value, the US default for that
/// environment is used: HK, JP, and ZA production authentication uses the US
/// production authentication limit, and every test environment other than US
/// and EU uses the US test defaults. Unqualified custom or unknown endpoints get
/// [`RateLimitConfig::default`], which is the US production default. A custom
/// HTTPS deployment shares its origin's history with other clients, while
/// loopback fixture endpoints have private pools. Setting [`ClientBuilder::rate_limits`] or
/// [`ClientBuilder::max_exit_reserve`] explicitly selects an independent
/// policy while continuing to share shared-origin history and cooldown.
/// A limiter installed with [`ClientBuilder::rate_limiter`] takes precedence
/// and uses its own admission pool and configured maximum; calling
/// `rate_limits` replaces a previously installed limiter and rejoins the
/// origin's process pool where applicable. See `docs/rate-limits.md` for the
/// regional tables and fallback policy.
///
/// The effective maximum exit reserve of a builder-created limiter is bounded
/// by both the configured maximum and the order-mutation request limit: a
/// reserve must be strictly smaller than that limit, so an order-mutation limit
/// of `N` permits at most `N - 1` reserved requests.
#[must_use = "a ClientBuilder does nothing until build is called"]
pub struct ClientBuilder {
    credentials: Credentials,
    endpoints: Endpoints,
    signature_algorithm: SignatureAlgorithm,
    request_timeout: Duration,
    admission_timeout: Option<Duration>,
    response_limit: usize,
    resolver: Option<Arc<dyn AddressResolver>>,
    clock: Arc<dyn Clock>,
    nonce_source: Arc<dyn Fn() -> Result<String, Error> + Send + Sync>,
    existing_access_token: Option<SecretString>,
    token_wait_timeout: Duration,
    token_poll_interval: Duration,
    rate_limit_config: RateLimitConfig,
    use_default_policy: bool,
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
            signature_algorithm: SignatureAlgorithm::default(),
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            admission_timeout: None,
            response_limit: DEFAULT_RESPONSE_LIMIT,
            resolver: None,
            clock: Arc::new(SystemClock),
            nonce_source: Arc::new(generate_nonce),
            existing_access_token: None,
            token_wait_timeout: DEFAULT_TOKEN_WAIT_TIMEOUT,
            token_poll_interval: DEFAULT_TOKEN_POLL_INTERVAL,
            rate_limit_config,
            use_default_policy: true,
            rate_limiter: None,
            max_exit_reserve: None,
        }
    }

    /// Selects the documented request signature dialect. The official SDK's
    /// HMAC-SHA256 dialect is the default in every region. The legacy
    /// HMAC-SHA1/MD5 option is accepted only for an explicitly declared Hong
    /// Kong deployment; [`Self::build`] rejects it for other deployments.
    /// The client never changes algorithms in response to a request failure.
    pub fn signature_algorithm(mut self, algorithm: SignatureAlgorithm) -> Self {
        self.signature_algorithm = algorithm;
        self
    }

    /// Sets the per-request HTTP timeout, covering connection preparation and
    /// the response. The default is 15 seconds.
    ///
    /// This also sets the default rate-admission timeout unless
    /// [`ClientBuilder::admission_timeout`] is set explicitly. A zero or
    /// unrepresentable monotonic timeout is rejected by [`ClientBuilder::build`].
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
    /// The per-request HTTP timeout starts before connection preparation;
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

    /// Supplies the caller-owned hostname resolver for REST and streaming
    /// connections. Numeric IP literals and exact `localhost` fixtures do not
    /// require a resolver. Other hostnames fail before sending a request unless
    /// one is supplied. The client never performs implicit OS DNS lookups.
    pub fn resolver(mut self, resolver: impl AddressResolver + 'static) -> Self {
        self.resolver = Some(Arc::new(resolver));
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
    /// [`ClientBuilder::build`] rejects tokens that are not exactly 32
    /// hexadecimal ASCII characters.
    pub fn existing_access_token(mut self, token: impl Into<String>) -> Self {
        let token = Zeroizing::new(token.into());
        self.existing_access_token = Some(SecretString::from(token.as_str()));
        self
    }

    /// Sets how long [`Client::authenticate`] waits for a pending token.
    ///
    /// The default is five minutes, matching the provider's verification window.
    /// A zero timeout, or one that cannot be represented on the Tokio monotonic
    /// clock, is rejected by [`ClientBuilder::build`].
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
    /// policy. This override creates an independent budget and reserve policy,
    /// shared by clones of the built client, and uses the origin's
    /// shared admission history and cooldown where applicable.
    /// Calling this replaces any limiter previously installed with
    /// [`ClientBuilder::rate_limiter`]. If [`ClientBuilder::max_exit_reserve`]
    /// was set, that maximum is applied after this config at build; otherwise
    /// the config's own maximum exit reserve (default 50) applies. The
    /// effective maximum exit reserve is also bounded by the order-mutation
    /// request limit (at most `order_mutation.max_requests() - 1`); see
    /// [`ClientBuilder::max_exit_reserve`].
    pub fn rate_limits(mut self, config: RateLimitConfig) -> Self {
        self.rate_limit_config = config;
        self.use_default_policy = false;
        self.rate_limiter = None;
        self
    }

    /// Uses an existing shared limiter for this client.
    ///
    /// Pass clones of one [`RateLimiter`] to share an explicit admission pool
    /// and policy across clients and threads independently of default
    /// pool selection. A shared limiter keeps its own configured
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
    /// Setting a maximum explicitly selects an independent reserve policy,
    /// unless an existing limiter is installed with [`ClientBuilder::rate_limiter`].
    /// Non-loopback deployments continue to share their origin's admission history.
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
    /// limit, or token polling interval is zero, when the admission timeout
    /// (explicit or defaulted from the request timeout) is zero or cannot be
    /// represented on the monotonic clock, when the token wait timeout is zero
    /// or cannot be represented on the monotonic clock, when a supplied existing
    /// access token is not exactly 32 hexadecimal ASCII characters, when
    /// the builder-created limiter's configured maximum exit reserve is below
    /// its configured exit reserve, or when TLS/HTTP client setup fails.
    pub fn build(self) -> Result<Client, Error> {
        if self.signature_algorithm == SignatureAlgorithm::HmacSha1Legacy
            && self.endpoints.region() != Some(crate::Region::Hk)
        {
            return Err(Error::Configuration(
                ConfigurationError::UnsupportedSignatureAlgorithm,
            ));
        }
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
        if self.token_wait_timeout.is_zero()
            || tokio::time::Instant::now()
                .checked_add(self.token_wait_timeout)
                .is_none()
        {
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
            if let Some(origin) = self.endpoints.rate_pool_origin() {
                let deployment = if self.use_default_policy && self.max_exit_reserve.is_none() {
                    self.endpoints.region().zip(self.endpoints.environment())
                } else {
                    None
                };
                RateLimiter::for_origin(origin, deployment, config)
            } else {
                RateLimiter::new(config)
            }
        };
        let http = build_http_client(self.request_timeout)?;
        Ok(Client {
            credentials: Arc::new(self.credentials),
            endpoints: self.endpoints,
            signature_algorithm: self.signature_algorithm,
            http,
            admission_timeout,
            response_limit: self.response_limit,
            resolver: self.resolver,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Environment, RateLimitKind, Region};

    fn deployment_builder(region: Region, environment: Environment) -> ClientBuilder {
        let credentials = Credentials::new("fixture-key", "fixture-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must be valid: {error}"));
        let endpoints = Endpoints::new(region, environment)
            .unwrap_or_else(|error| panic!("fixture endpoint must be valid: {error}"));
        ClientBuilder::new(credentials, endpoints)
    }

    fn custom_builder(base: &str) -> ClientBuilder {
        let credentials = Credentials::new("fixture-key", "fixture-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must be valid: {error}"));
        let endpoints = Endpoints::custom(base)
            .unwrap_or_else(|error| panic!("fixture endpoint must be valid: {error}"));
        ClientBuilder::new(credentials, endpoints)
    }

    #[tokio::test(start_paused = true)]
    async fn independent_clients_share_default_deployment_pool_and_cooldown() {
        let environment = Environment::Production;
        let first = deployment_builder(Region::Jp, environment)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        let limit = first.rate_limiter.config().auth();
        for _ in 0..limit.max_requests() {
            assert!(first.rate_limiter.try_acquire(RateLimitKind::Auth).is_ok());
        }
        first.rate_limiter.apply_cooldown(Duration::from_secs(20));
        drop(first);

        let rebuilt = deployment_builder(Region::Jp, environment)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        assert!(
            rebuilt
                .rate_limiter
                .try_acquire(RateLimitKind::Auth)
                .is_err()
        );
        assert!(
            rebuilt
                .rate_limiter
                .try_acquire(RateLimitKind::MarketData)
                .is_err()
        );

        for isolated in [
            deployment_builder(Region::Jp, Environment::Test),
            deployment_builder(Region::Hk, environment),
            deployment_builder(Region::Jp, environment).rate_limiter(RateLimiter::new(
                RateLimitConfig::for_region(Region::Jp, environment),
            )),
        ] {
            let client = isolated
                .build()
                .unwrap_or_else(|error| panic!("isolated client must build: {error}"));
            assert!(client.rate_limiter.try_acquire(RateLimitKind::Auth).is_ok());
        }
        tokio::time::advance(Duration::from_secs(20)).await;
        assert!(
            rebuilt
                .rate_limiter
                .try_acquire(RateLimitKind::Auth)
                .is_ok()
        );
        assert!(
            rebuilt
                .rate_limiter
                .try_acquire(RateLimitKind::MarketData)
                .is_ok()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn alias_and_override_policies_share_origin_history_and_cooldown() {
        let environment = Environment::Production;
        let za = deployment_builder(Region::Za, environment)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        assert_eq!(
            za.rate_limiter.config().auth().window(),
            Duration::from_secs(10)
        );
        for _ in 0..za.rate_limiter.config().auth().max_requests() {
            assert!(za.rate_limiter.try_acquire(RateLimitKind::Auth).is_ok());
        }
        tokio::time::advance(Duration::from_secs(11)).await;
        assert!(za.rate_limiter.try_acquire(RateLimitKind::Auth).is_ok());

        let au = deployment_builder(Region::Au, environment)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        assert_eq!(
            au.rate_limiter.config().auth().window(),
            Duration::from_secs(30)
        );
        let refusal = au
            .rate_limiter
            .try_acquire(RateLimitKind::Auth)
            .expect_err("shared origin must retain attempts from the shorter policy");
        assert_eq!(refusal.retry_after, Duration::from_secs(19));

        let override_config = RateLimitConfig::for_region(Region::Au, environment).with_auth(
            crate::RateLimit::new(1, Duration::from_secs(5))
                .unwrap_or_else(|error| panic!("fixture rate must be valid: {error}")),
        );
        let explicit_rate = deployment_builder(Region::Au, environment)
            .rate_limiter(RateLimiter::new(override_config))
            .rate_limits(override_config)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        let refused = explicit_rate
            .rate_limiter
            .try_acquire(RateLimitKind::Auth)
            .expect_err("override must respect an alias's prior attempt");
        assert_eq!(refused.retry_after, Duration::from_secs(5));

        let explicit_reserve = deployment_builder(Region::Au, environment)
            .max_exit_reserve(10)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        explicit_reserve
            .set_exit_reserve(10)
            .unwrap_or_else(|error| panic!("fixture reserve must be valid: {error}"));
        assert_eq!(explicit_reserve.rate_limiter.config().exit_reserve(), 10);
        assert_eq!(au.rate_limiter.config().exit_reserve(), 0);
        assert_eq!(za.rate_limiter.config().exit_reserve(), 0);
        let refused = explicit_reserve
            .rate_limiter
            .try_acquire(RateLimitKind::Auth)
            .expect_err("reserve override must share prior attempts");
        assert_eq!(refused.retry_after, Duration::from_secs(19));

        za.rate_limiter.apply_cooldown(Duration::from_secs(40));
        for client in [au, explicit_rate, explicit_reserve] {
            let refused = client
                .rate_limiter
                .try_acquire(RateLimitKind::MarketData)
                .expect_err("a new policy cannot bypass a shared cooldown");
            assert_eq!(refused.reason, crate::RateLimitReason::ProviderCooldown);
        }
        assert!(
            deployment_builder(Region::Au, Environment::Test)
                .build()
                .unwrap_or_else(|error| panic!("fixture client must build: {error}"))
                .rate_limiter
                .try_acquire(RateLimitKind::MarketData)
                .is_ok()
        );
        tokio::time::advance(Duration::from_secs(40)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn custom_https_origins_use_shared_history_with_separate_policy() {
        let unknown = custom_builder("https://rest.fixture.test/v1")
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        let limit = unknown.rate_limiter.config().auth();
        for _ in 0..limit.max_requests() {
            assert!(
                unknown
                    .rate_limiter
                    .try_acquire(RateLimitKind::Auth)
                    .is_ok()
            );
        }
        let normalized_alias = custom_builder("https://REST.fixture.test:443/v2/")
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        assert!(
            normalized_alias
                .rate_limiter
                .try_acquire(RateLimitKind::Auth)
                .is_err()
        );
        let other_port = custom_builder("https://rest.fixture.test:444/v1")
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        assert!(
            other_port
                .rate_limiter
                .try_acquire(RateLimitKind::Auth)
                .is_ok()
        );

        let known = custom_builder("https://api.webull.com.my/custom")
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        known.rate_limiter.apply_cooldown(Duration::from_secs(20));
        let built_in = deployment_builder(Region::My, Environment::Production)
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        assert_eq!(
            built_in.rate_limiter.config().auth().window(),
            Duration::from_secs(30)
        );
        assert_eq!(
            known.rate_limiter.config().auth().window(),
            Duration::from_secs(10)
        );
        let refused = built_in
            .rate_limiter
            .try_acquire(RateLimitKind::MarketData)
            .expect_err("custom HTTPS alias must share built-in origin cooldown");
        assert_eq!(refused.reason, crate::RateLimitReason::ProviderCooldown);

        let fixture = custom_builder("http://localhost:1234/")
            .build()
            .unwrap_or_else(|error| panic!("fixture client must build: {error}"));
        fixture.rate_limiter.apply_cooldown(Duration::from_secs(20));
        assert!(
            custom_builder("http://localhost:1234/")
                .build()
                .unwrap_or_else(|error| panic!("fixture client must build: {error}"))
                .rate_limiter
                .try_acquire(RateLimitKind::MarketData)
                .is_ok()
        );
    }
}
