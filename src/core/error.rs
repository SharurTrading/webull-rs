// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Typed client errors.

use std::{fmt, time::Duration};

use thiserror::Error;

use crate::auth::TokenStatus;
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
    /// A credential value was empty, padded, or not a valid header value.
    #[error("invalid credential: {0}")]
    InvalidCredential(CredentialField),
    /// The configured request timeout was zero.
    #[error("request timeout must be greater than zero")]
    InvalidRequestTimeout,
    /// The configured response size limit was zero.
    #[error("response size limit must be greater than zero")]
    InvalidResponseLimit,
    /// The configured token polling interval was zero.
    #[error("token polling interval must be greater than zero")]
    InvalidTokenPollInterval,
    /// A configured rate limit had zero requests or a zero/unrepresentable window.
    #[error("rate limit must have a positive request count and window")]
    InvalidRateLimit,
    /// The exit reserve exceeded the documented maximum of 50 requests.
    #[error("exit reserve exceeds the maximum of 50 requests")]
    ExitReserveExceedsMaximum,
    /// The exit reserve would leave no ordinary order-mutation capacity.
    #[error("exit reserve must be smaller than the order-mutation request limit")]
    ExitReserveExhaustsCapacity,
    /// The token wait deadline could not be represented.
    #[error("token wait duration is out of range")]
    InvalidTokenWaitDuration,
    /// A supplied existing access token was empty or padded.
    #[error("existing access token is invalid")]
    InvalidExistingToken,
    /// The TLS trust configuration could not be built.
    #[error("TLS configuration failed")]
    TlsSetup,
    /// The HTTP transport client could not be built.
    #[error("HTTP client configuration failed")]
    HttpClientBuild,
    /// The response body limit or another counter overflowed.
    #[error("internal limit overflow")]
    LimitOverflow,
}

/// Safe category for a failure before a complete HTTP response arrived.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TransportFailure {
    /// Complete response headers timed out.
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
    /// A required JSON field was absent.
    MissingField(&'static str),
    /// A JSON field was present but had an unsupported shape or value.
    InvalidField(&'static str),
}

/// Client errors never retain request headers, tokens, or raw response bodies.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    /// Invalid client or endpoint configuration.
    #[error("configuration error: {0}")]
    Configuration(ConfigurationError),
    /// Invalid caller input rejected before network admission.
    #[error("invalid input: {0}")]
    Validation(&'static str),
    /// Signing the request failed before any request was sent.
    #[error("request signing failed")]
    Signing,
    /// The operating system random source failed to produce a nonce.
    #[error("secure random source failed")]
    Randomness,
    /// The HTTP request failed without a complete response.
    #[error("{operation} failed during transport: {category:?}")]
    Transport {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Safe transport failure category.
        category: TransportFailure,
    },
    /// The provider answered with a non-success HTTP status.
    #[error("{operation} returned HTTP {status}{}", HttpCodeSuffix(error_code.as_deref()))]
    Http {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// HTTP status code.
        status: u16,
        /// Provider error code, when the response carried one.
        error_code: Option<String>,
        /// Provider request identifier, when present.
        request_id: Option<String>,
        /// Provider explanation, redacted in formatting and debugging.
        message: Option<VenueMessage>,
    },
    /// The response exceeded the configured streaming size bound.
    #[error("{operation} response exceeded the configured {limit}-byte limit")]
    ResponseTooLarge {
        /// Operation identity, never a signed URL.
        operation: &'static str,
        /// Configured maximum response bytes.
        limit: usize,
    },
    /// A successful response did not match the expected wire model.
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
    /// Token status is not usable for authenticated requests.
    #[error("access token is not usable: {status}")]
    TokenNotUsable {
        /// Observed unusable token status.
        status: TokenStatus,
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
