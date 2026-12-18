// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Typed client errors.

use std::{fmt, time::Duration};

use thiserror::Error;

use crate::auth::TokenStatus;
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
    /// The configured request timeout was zero.
    #[error("request timeout must be greater than zero")]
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
    #[error("rate limit must have a positive request count and window")]
    InvalidRateLimit,
    /// The exit reserve exceeded the configured maximum exit reserve, or a
    /// configured maximum was lowered below the current reserve.
    #[error("exit reserve exceeds the configured maximum")]
    ExitReserveExceedsMaximum,
    /// The exit reserve would leave no ordinary order-mutation capacity.
    #[error("exit reserve must be smaller than the order-mutation request limit")]
    ExitReserveExhaustsCapacity,
    /// The token wait deadline could not be represented.
    #[error("token wait duration is out of range")]
    InvalidTokenWaitDuration,
    /// A supplied existing access token was empty or contained a character
    /// outside visible ASCII, so it could not be sent as a header value.
    #[error("existing access token is invalid")]
    InvalidExistingToken,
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
}

/// Client errors never retain request headers, tokens, or raw response bodies.
///
/// Provider error text is retained only as a redacted, zeroizing
/// [`VenueMessage`]. HTTP errors retain the safe status, venue error code,
/// request identifier, and parsed `Retry-After` timing when the provider
/// supplied them; a body that could not be read keeps its status and the typed
/// read failure as [`Self::HttpBodyUnreadable`]. Rate-admission failures retain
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
    Configuration(ConfigurationError),
    /// A request value failed validation before the request was sent.
    #[error("invalid request value: {0}")]
    Validation(ValidationError),
    /// A request body could not be encoded before any request was sent.
    #[error("{operation} request body could not be encoded")]
    Encode {
        /// Operation identity, never a signed URL.
        operation: &'static str,
    },
    /// Signing the request failed before any request was sent.
    #[error("request signing failed")]
    Signing,
    /// The operating system random source failed to produce a nonce.
    #[error("secure random source failed")]
    Randomness,
    /// The HTTP request failed before complete response headers arrived.
    ///
    /// Body-read failures after headers arrived are reported as
    /// [`Self::HttpBodyUnreadable`] with their HTTP status; no partial body is
    /// retained or exposed.
    #[error("{operation} failed during transport: {category:?}")]
    Transport {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Safe transport failure category.
        category: TransportFailure,
    },
    /// The provider answered with a non-success HTTP status.
    ///
    /// The variant is non-exhaustive so additional safe provider evidence can
    /// be retained without breaking pattern matches.
    #[error("{operation} returned HTTP {status}{}", HttpCodeSuffix(error_code.as_deref()))]
    #[non_exhaustive]
    Http {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// HTTP status code.
        status: u16,
        /// Provider error code, when the response carried one. Unknown future
        /// codes are preserved verbatim and do not imply definitive rejection.
        error_code: Option<String>,
        /// Provider request identifier, when present.
        request_id: Option<String>,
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
        /// Provider request identifier, when present.
        request_id: Option<String>,
        /// Retry timing parsed from the provider's `Retry-After` header, when
        /// the header was present and parseable.
        retry_after: Option<Duration>,
        /// Typed failure while reading the response body.
        #[source]
        body_error: Box<Error>,
    },
    /// Rate admission was not completed for an outbound request.
    ///
    /// Three cases produce this error:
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
    /// `retry_after` is the advisory rolling-window delay at refusal and may be
    /// zero when capacity was available.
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
        /// Advisory rolling-window delay after which the same admission class
        /// could next fit at the time of refusal.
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
    /// Token verification remained pending until the wait deadline elapsed.
    #[error("token verification did not complete within {timeout:?} (last status: {last_status})")]
    TokenWaitTimeout {
        /// Configured wait deadline.
        timeout: Duration,
        /// Last observed token status.
        last_status: TokenStatus,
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
    /// Returns the safe provider error code for an [`Self::Http`] failure.
    #[must_use]
    pub fn error_code(&self) -> Option<&str> {
        match self {
            Self::Http { error_code, .. } => error_code.as_deref(),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct HttpCodeSuffix<'a>(Option<&'a str>);

impl fmt::Display for HttpCodeSuffix<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(code) = self.0 {
            write!(formatter, " ({code})")
        } else {
            Ok(())
        }
    }
}
