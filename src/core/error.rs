// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Typed client errors.

use std::{fmt, time::Duration};

use thiserror::Error;

use crate::auth::{AccessToken, TokenStatus};
use crate::core::rate::{RateLimitKind, RateLimitReason};
use crate::core::venue_message::VenueMessage;

/// A credential field whose value was rejected during configuration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum CredentialField {
    /// Webull application key sent as `x-app-key`.
    AppKey,
    /// Webull application secret used only to compute request signatures.
    AppSecret,
}

impl fmt::Display for CredentialField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::AppKey => "app key",
            Self::AppSecret => "app secret",
        })
    }
}

/// Invalid client configuration detected before any request is sent.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum ConfigurationError {
    /// The endpoint URL could not be parsed or has no host.
    #[error("endpoint URL is invalid")]
    InvalidEndpoint,
    /// A remote endpoint did not use HTTPS.
    #[error("endpoint must use HTTPS except exact loopback fixture hosts")]
    InsecureEndpoint,
    /// The endpoint contained URL credentials, a query, or a fragment.
    #[error("endpoint must not contain credentials, a query, or a fragment")]
    SensitiveEndpointComponents,
    /// A required credential value was missing.
    #[error("missing credential: {0}")]
    MissingCredential(CredentialField),
    /// A credential value was empty, had surrounding whitespace, or contained
    /// a character not permitted for that field.
    #[error("invalid credential: {0}")]
    InvalidCredential(CredentialField),
    /// The configured request timeout was zero or not representable on the
    /// monotonic clock used for transport deadlines.
    #[error("request timeout must be greater than zero and representable on the monotonic clock")]
    InvalidRequestTimeout,
    /// The configured rate-admission timeout was zero or could not be
    /// represented on the monotonic clock used for admission deadlines.
    #[error("admission timeout must be greater than zero and representable on the monotonic clock")]
    InvalidAdmissionTimeout,
    /// The configured response size limit was zero.
    #[error("response size limit must be greater than zero")]
    InvalidResponseLimit,
    /// The configured token polling interval was zero.
    #[error("token polling interval must be greater than zero")]
    InvalidTokenPollInterval,
    /// A configured rate limit had zero requests or a zero/unrepresentable window.
    #[error("rate limit must have a positive request count and a positive representable window")]
    InvalidRateLimit,
    /// The exit reserve exceeded the configured maximum exit reserve, or a
    /// configured maximum was lowered below the current reserve.
    #[error("exit reserve exceeds the configured maximum")]
    ExitReserveExceedsMaximum,
    /// The exit reserve would leave no ordinary order-mutation capacity.
    #[error("exit reserve must be smaller than the order-mutation request limit")]
    ExitReserveExhaustsCapacity,
    /// The token wait timeout was zero or could not be represented on the
    /// monotonic clock used for the wait deadline.
    #[error(
        "token wait timeout must be greater than zero and representable on the monotonic clock"
    )]
    InvalidTokenWaitDuration,
    /// A supplied existing access token did not match the provider's
    /// required shape of 32 ASCII hexadecimal characters.
    #[error("existing access token is invalid")]
    InvalidExistingToken,
    /// Legacy HMAC-SHA1 signing was requested without an explicit Hong Kong
    /// deployment. Other deployments use HMAC-SHA256.
    #[error("legacy signature mode requires an explicit Hong Kong deployment")]
    UnsupportedSignatureAlgorithm,
    /// The TLS trust configuration could not be built.
    #[error("TLS configuration failed")]
    TlsSetup,
    /// The HTTP transport client could not be built.
    #[error("HTTP client configuration failed")]
    HttpClientBuild,
}

/// Safe category for a failure before a complete HTTP response arrived.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TransportFailure {
    /// Caller-owned hostname resolution was unavailable or failed before
    /// connecting. No signed HTTP request was sent and admission was refunded.
    ResolutionFailed(crate::ResolveError),
    /// Establishing the connection timed out before any signed HTTP request
    /// was sent. The uncommitted rate permit was refunded.
    ConnectionTimeout,
    /// TCP or TLS preparation failed before any signed HTTP request was
    /// sent. The uncommitted rate permit was refunded.
    ConnectionFailed,
    /// The request timed out before complete response headers arrived.
    ResponseHeadersTimeout,
    /// The request failed before complete response headers arrived.
    ResponseHeadersFailed,
    /// Complete response headers arrived, but the body timed out.
    ResponseBodyTimeout,
    /// Complete response headers arrived, but the body could not be read.
    ResponseBodyFailed,
}

/// Why a successful response could not be decoded into its model.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum DecodeFailure {
    /// The response body was not valid JSON.
    Json,
    /// The response body was valid JSON but not the expected object shape.
    UnexpectedShape,
    /// A required JSON field was absent.
    MissingField(&'static str),
    /// A JSON field was present but had an unsupported shape or value.
    InvalidField(&'static str),
}

/// A request value rejected by pre-send validation.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum ValidationError {
    /// The injected nonce source returned an empty nonce or one containing a
    /// character outside visible ASCII.
    #[error("request nonce must be non-empty visible ASCII characters")]
    Nonce,
    /// A generated or derived value could not be represented as an HTTP header
    /// value.
    #[error("request header value is not valid")]
    RequestHeader,
    /// The selected regional deployment does not document the requested
    /// product capability. No request was sent.
    #[error("{region} does not support {capability}")]
    UnsupportedRegionalCapability {
        /// Selected Webull region.
        region: crate::Region,
        /// Safe static capability name, never a caller-supplied identifier.
        capability: &'static str,
    },
}

/// Client errors never retain request headers, token values, or raw response
/// bodies, except a redacted, zeroizing [`AccessToken`] explicitly preserved
/// for recovery by [`Self::TokenCheckFailed`], [`Self::TokenWaitTimeout`],
/// and [`Self::AuthenticationSuperseded`].
///
/// Untrusted provider response text is retained in a redacted, zeroizing
/// [`VenueMessage`]. HTTP errors retain the safe status, venue error code,
/// request identifier, and parsed `Retry-After` timing when the provider
/// supplied them; a body that could not be read keeps its status and the typed
/// read failure as [`Self::HttpBodyUnreadable`]. A successful HTTP response
/// whose body cannot be decoded retains its evidence as [`Self::HttpDecode`].
/// Rate-admission failures retain
/// the operation, category, reason, and advisory retry delay. A refused or
/// queued-expired admission is neither signed nor sent; a permit refused at
/// commit may follow local signing but is never sent and consumes no capacity.
/// A successful commit re-anchors the rolling window at the commit instant.
/// Unknown venue error codes are reported as received and are never treated as
/// a definitive rejection; the client performs no automatic retries.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    /// Invalid client or endpoint configuration.
    #[error("configuration error: {0}")]
    Configuration(#[source] ConfigurationError),
    /// A request value failed validation before the request was sent.
    #[error("invalid request value: {0}")]
    Validation(#[source] ValidationError),
    /// A request body could not be encoded before any request was sent.
    #[error("{operation} request body could not be encoded")]
    Encode {
        /// Operation identity, never a signed URL.
        operation: &'static str,
    },
    /// The caller withdrew permission before the order request was sent.
    #[error("order guard refused dispatch")]
    OrderGuardRefused,
    /// Signing the request failed before any request was sent.
    #[error("request signing failed")]
    Signing,
    /// The operating system random source failed to produce a nonce.
    #[error("secure random source failed")]
    Randomness,
    /// The HTTP request failed before complete response headers arrived.
    ///
    /// Connection-preparation failures certify that no signed HTTP request was
    /// sent. Failures during the subsequent request or response-header phase
    /// are ambiguous. Body-read failures after headers arrived are reported as
    /// [`Self::HttpBodyUnreadable`] with their HTTP status; no partial body is
    /// retained or exposed.
    #[error("{operation} failed during transport: {category:?}")]
    Transport {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Safe transport failure category.
        category: TransportFailure,
    },
    /// The provider answered with an HTTP status outside the operation's
    /// documented success contract, including unsupported 2xx responses.
    ///
    /// The provider error envelope is parsed best-effort: a malformed or
    /// unsupported envelope shape leaves `error_code` and `message` absent while
    /// the HTTP status, request identifier, and retry timing are retained.
    /// Repeated fields cannot establish an authoritative code or message. The
    /// variant is non-exhaustive so additional safe provider evidence can be
    /// retained without breaking pattern matches.
    #[error("{operation} returned HTTP {status}")]
    #[non_exhaustive]
    Http {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// HTTP status code.
        status: u16,
        /// Provider error code, when the response carried one. Unknown future
        /// codes are preserved verbatim and do not imply definitive rejection.
        /// The provider may echo sensitive data, so formatting is redacted.
        error_code: Option<VenueMessage>,
        /// Whether `error_code` was a single, unambiguous canonical string
        /// field, without conflicting alias evidence.
        canonical_error_code: bool,
        /// Additional `code` alias evidence when the canonical field was also
        /// present. An alias alone never establishes a definitive outcome.
        alternate_error_code: Option<Box<VenueMessage>>,
        /// Provider request identifier, when present, redacted in formatting.
        request_id: Option<VenueMessage>,
        /// Retry timing parsed from the provider's `Retry-After` header, when
        /// the header was present and parseable as delta-seconds or an
        /// HTTP-date. `None` when the header was absent or unparseable.
        retry_after: Option<Duration>,
        /// Provider explanation, redacted in formatting and debugging and
        /// zeroized on drop.
        message: Option<VenueMessage>,
    },
    /// The provider answered with an HTTP status, but the response body could
    /// not be read.
    ///
    /// This covers successful and non-success statuses alike. HTTP status,
    /// request identifier, `Retry-After` timing, and the typed body-read
    /// failure are retained; the venue error code and message are unavailable
    /// because the body could not be read. No default or empty body is
    /// substituted for the failed read.
    #[error("{operation} returned HTTP {status}; the response body could not be read")]
    #[non_exhaustive]
    HttpBodyUnreadable {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// HTTP status code.
        status: u16,
        /// Provider request identifier, when present, redacted in formatting.
        request_id: Option<VenueMessage>,
        /// Retry timing parsed from the provider's `Retry-After` header, when
        /// the header was present and parseable.
        retry_after: Option<Duration>,
        /// Typed failure while reading the response body.
        #[source]
        body_error: Box<Error>,
    },
    /// A successful HTTP response was fully read but its body could not be
    /// decoded. The HTTP status, identifier and retry timing remain available
    /// alongside the typed decoder failure. No raw body is retained.
    #[error("{operation} returned HTTP {status}; the response could not be decoded: {source}")]
    #[non_exhaustive]
    HttpDecode {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Successful HTTP status code.
        status: u16,
        /// Provider request identifier, redacted in formatting.
        request_id: Option<VenueMessage>,
        /// Parsed `Retry-After` timing, when available.
        retry_after: Option<Duration>,
        /// Underlying typed decoding failure.
        #[source]
        source: Box<Error>,
    },
    /// Rate admission was not completed for an outbound request.
    ///
    /// The following cases produce this error:
    ///
    /// - Admission was refused or the queued admission deadline elapsed before
    ///   a permit was granted: the request is neither signed nor sent, and no
    ///   capacity is consumed.
    /// - A permit's own admission deadline elapsed after it was granted
    ///   (including during local preparation): the stale permit is refused at
    ///   commit with `RateLimitReason::DeadlineElapsed`, its entry is refunded
    ///   or is already absent, and the request may already be signed but is
    ///   never sent.
    /// - A permit's window entry aged out before commit and could not be
    ///   re-admitted: commit refuses with `RateLimitReason::QueueBusy` when a
    ///   same-class waiter is queued, or `RateLimitReason::WindowFull` when the
    ///   admission class has no spare capacity. The request may already be
    ///   signed, the stale entry is never consumed, no capacity is consumed,
    ///   and the request is never sent.
    /// - Provider cooldown evidence blocks admission or invalidates permission
    ///   at commit (`RateLimitReason::ProviderCooldown`). A refused commit
    ///   refunds its window entry and sends nothing.
    /// - A policy's requested window overlaps discarded shared history
    ///   (`RateLimitReason::HistoryUnavailable`). Admission stays closed until
    ///   the missing history is outside that window.
    ///
    /// A successful commit revalidates the entry under the window lock and
    /// always leaves an entry timestamped at commit time: a current entry is
    /// re-anchored to commit time, and one that aged out is re-admitted at
    /// commit time when capacity and same-class fairness allow. Every
    /// successful commit therefore anchors the rolling window at the commit
    /// instant. `RateLimitReason::DeadlineElapsed` covers queued admission
    /// expiry and permits refused because their own deadline elapsed; a stale
    /// window entry that cannot be re-admitted is refused with `QueueBusy` or
    /// `WindowFull`, not `DeadlineElapsed`.
    ///
    /// `retry_after` is the advisory delay at refusal, accounting for the
    /// provider cooldown, retained history, and rolling window. It may be zero
    /// when capacity was available and no cooldown or history restriction applied.
    #[error(
        "{operation} rate admission was not completed: {reason} ({kind}); retry after {retry_after:?}"
    )]
    #[non_exhaustive]
    RateLimitExceeded {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Admission category whose rolling window or queue applied.
        kind: RateLimitKind,
        /// Why admission was not completed.
        reason: RateLimitReason,
        /// Advisory delay after which the same admission class could next fit
        /// at the time of refusal, accounting for provider cooldown, retained
        /// history, and the rolling window.
        retry_after: Duration,
    },
    /// The response exceeded the configured streaming size bound.
    ///
    /// Reported as the source of [`Self::HttpBodyUnreadable`] so the HTTP
    /// status is retained. The partial body read before the bound was
    /// recognized is discarded and zeroized; it is not exposed.
    #[error("{operation} response exceeded the configured {limit}-byte limit")]
    ResponseTooLarge {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Configured maximum response bytes.
        limit: usize,
    },
    /// A response buffer could not be allocated within the configured size
    /// bound. Any already-read plaintext is zeroized on the error path.
    #[error("{operation} could not allocate a {requested}-byte response buffer")]
    ResponseAllocationFailed {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Requested allocation size in bytes.
        requested: usize,
        /// Safe allocation failure evidence.
        #[source]
        source: std::collections::TryReserveError,
    },
    /// A successful response did not match the expected wire model.
    ///
    /// The response body is not retained; only the safe failure category is
    /// kept.
    #[error("{operation} returned an invalid response: {failure:?}")]
    Decode {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Safe decode failure category.
        failure: DecodeFailure,
    },
    /// Another call to authenticate is already in progress on this client or a clone.
    #[error("authentication is already in progress")]
    AuthenticationInProgress,
    /// A product request lacked current authenticated authority or that
    /// authority was explicitly revoked before the request could be sent.
    /// No signed product request was submitted and uncommitted admission was
    /// refunded.
    #[error("product request requires current authenticated authority")]
    AuthenticationRequired,
    /// The owning market-data socket began closing or closed before its
    /// signed control could be sent. Uncommitted admission is refunded.
    #[error("market stream generation closing or closed before control dispatch")]
    StreamGenerationClosed,
    /// The token state was explicitly cleared during authentication, preventing
    /// the attempt from installing a token or changing the cleared state.
    #[error("authentication was superseded by a token state change")]
    #[non_exhaustive]
    AuthenticationSuperseded {
        /// Token from the superseded operation, if one was observed.
        /// Its value is redacted in formatting and zeroized on drop.
        token: Option<AccessToken>,
    },
    /// Token verification was not confirmed before the wait deadline elapsed.
    ///
    /// The last observed token is preserved so the
    /// caller can retry authentication with the same token rather than starting
    /// another 2FA flow. Its value is redacted in `Debug` and zeroized on drop.
    #[error("token verification did not complete within {timeout:?} (last status: {last_status})")]
    #[non_exhaustive]
    TokenWaitTimeout {
        /// Configured wait deadline.
        timeout: Duration,
        /// Last observed token status.
        last_status: TokenStatus,
        /// Last observed token retained for recovery.
        token: AccessToken,
    },
    /// Verification of a newly created token failed before it completed.
    ///
    /// The create request succeeded, so the token is preserved for recovery
    /// instead of being silently dropped with the failed check. Its value is
    /// redacted in `Debug` and zeroized on drop.
    #[error("token verification failed after creating a token: {source}")]
    #[non_exhaustive]
    TokenCheckFailed {
        /// Created token retained for recovery.
        token: AccessToken,
        /// Underlying check-request failure.
        #[source]
        source: Box<Error>,
    },
    /// Token lifecycle status is not usable for authenticated requests.
    ///
    /// Returned when the provider reports a status other than `NORMAL` or
    /// `PENDING`, including `EXPIRED`, `INVALID`, and unrecognized future
    /// statuses.
    #[error("access token is not usable (provider status: {status})")]
    TokenNotUsable {
        /// Observed provider token status.
        status: TokenStatus,
    },
    /// A `NORMAL` token's expiry has passed according to the client clock.
    ///
    /// The observed provider status is preserved rather than rewritten to
    /// `EXPIRED`, and the provider expiry and the clock value used for the
    /// check are retained as evidence. An expired token is never sent:
    /// `authenticate` does not install one it has just received, and a signed
    /// request that observes its installed token expire during local
    /// preparation returns this error with the uncommitted admission refunded.
    /// An already-installed expired token remains installed until it is
    /// refreshed or cleared.
    #[error("access token expired at {expires_at} (checked at {now}; provider status: {status})")]
    TokenExpired {
        /// Observed provider token status.
        status: TokenStatus,
        /// Expiry reported by the provider.
        expires_at: jiff::Timestamp,
        /// Client clock value used for the expiry check.
        now: jiff::Timestamp,
    },
}

impl Error {
    /// Explicitly exposes the provider error code for an [`Self::Http`] failure.
    /// The remote value is untrusted and may contain sensitive data; do not log
    /// or persist it automatically.
    #[must_use]
    pub fn error_code(&self) -> Option<&str> {
        match self {
            Self::Http { error_code, .. } => {
                error_code.as_ref().map(VenueMessage::expose_sensitive_text)
            }
            _ => None,
        }
    }

    /// Exposes the provider's canonical error code only when it appeared as
    /// one unambiguous string in `error_code`. Aliases, malformed fields and
    /// conflicting values cannot establish a definitive provider outcome.
    #[must_use]
    pub fn canonical_error_code(&self) -> Option<&str> {
        match self {
            Self::Http {
                canonical_error_code: true,
                error_code,
                ..
            } => error_code.as_ref().map(VenueMessage::expose_sensitive_text),
            _ => None,
        }
    }

    /// Explicitly exposes a provider request identifier from an HTTP failure.
    /// The remote value is untrusted and may contain sensitive data; do not log
    /// or persist it automatically.
    #[must_use]
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Self::Http { request_id, .. }
            | Self::HttpBodyUnreadable { request_id, .. }
            | Self::HttpDecode { request_id, .. } => {
                request_id.as_ref().map(VenueMessage::expose_sensitive_text)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use super::*;

    #[test]
    fn wrapped_configuration_and_validation_errors_expose_typed_sources() {
        let configuration = Error::Configuration(ConfigurationError::InvalidRequestTimeout);
        assert!(
            configuration
                .source()
                .and_then(|source| source.downcast_ref::<ConfigurationError>())
                .is_some_and(|source| *source == ConfigurationError::InvalidRequestTimeout)
        );

        let validation = Error::Validation(ValidationError::Nonce);
        assert!(
            validation
                .source()
                .and_then(|source| source.downcast_ref::<ValidationError>())
                .is_some_and(|source| *source == ValidationError::Nonce)
        );
    }
}
