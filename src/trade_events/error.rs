// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

use std::{io, time::Duration};
use thiserror::Error;

use super::model::TradeEventMetadata;
use crate::{Error, ResolveError, VenueMessage};

/// Provider terminal controls, shared by both event channels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TradeEventTerminalKind {
    /// Authentication failed.
    AuthError,
    /// Another active subscription was already using this application key.
    ConnectionLimit,
    /// Server-side subscription expired.
    SubscriptionExpired,
}

/// Typed trade-event subscription or delivery failure. Errors retain provider
/// status and correlation evidence without formatting remote raw text.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TradeEventError {
    /// Unsupported or invalid event service URL.
    #[error("invalid trade-event endpoint")]
    InvalidEndpoint,
    /// Authentication or signed-request preparation failed.
    #[error("trade-event client request preparation failed: {0}")]
    Client(#[source] Box<Error>),
    /// Accounts must be a non-empty collection of distinct validated IDs.
    #[error("trade-event subscription accounts must be nonempty and distinct")]
    Accounts,
    /// The exact encoded subscription request exceeds the protocol limit.
    #[error("trade-event subscription request is too large")]
    RequestTooLarge,
    /// One application-key subscription is already active in this process.
    #[error("trade-event subscription already active for this application key")]
    AlreadyActive,
    /// Provider retry timing prevents another subscription attempt.
    #[error("trade-event subscription cooldown is active ({retry_after:?})")]
    Cooldown {
        /// Remaining provider cooldown.
        retry_after: Duration,
    },
    /// Secure random generation for a new local generation failed.
    #[error("trade-event secure random generation failed")]
    Entropy,
    /// Hostname resolution failed through the caller-owned resolver.
    #[error("trade-event hostname resolution failed: {0}")]
    Resolution(ResolveError),
    /// TCP or socket I/O failed.
    #[error("trade-event socket I/O failed ({kind:?})")]
    Io {
        /// Safe I/O error kind.
        kind: io::ErrorKind,
    },
    /// TLS setup, authentication, or HTTP/2 ALPN failed.
    #[error("trade-event TLS or ALPN negotiation failed")]
    Tls,
    /// The local connection preparation deadline elapsed.
    #[error("trade-event connection preparation timed out")]
    ConnectionTimeout,
    /// Initial HTTP response did not arrive before the local deadline.
    #[error("trade-event HTTP response headers timed out")]
    HeadersTimeout,
    /// HTTP/2 transport failed. Numeric HTTP/2 error reason is kept when known.
    #[error("trade-event HTTP/2 transport failed (reason: {reason:?})")]
    Http2 {
        /// Raw numeric HTTP/2 reason, where supplied by the protocol.
        reason: Option<u32>,
    },
    /// Server answered with a non-success status. If the bounded response
    /// body was unavailable, status and header evidence remain intact.
    #[error("trade-event endpoint returned HTTP {status}")]
    Http {
        /// HTTP status.
        status: u16,
        /// Header request identifier, if supplied.
        request_id: Option<VenueMessage>,
        /// Documented retry timing, if supplied.
        retry_after: Option<Duration>,
        /// Request ID observed separately in final trailers, if supplied.
        /// Boxed to keep the error enum compact when both header and body
        /// evidence are also present.
        trailer_request_id: Option<Box<VenueMessage>>,
        /// Provider retry timing separately observed in final trailers.
        trailer_retry_after: Option<Duration>,
        /// Provider error code, if a readable JSON response supplied it.
        provider_code: Option<VenueMessage>,
        /// Redacted provider error message, if supplied.
        message: Option<VenueMessage>,
        /// Whether a complete bounded error response was read.
        body_complete: bool,
    },
    /// A success response used the wrong content-type header.
    #[error("trade-event response content type was unexpected (HTTP {status})")]
    ContentType {
        /// Observed HTTP status.
        status: u16,
        /// Header request ID, when provided.
        request_id: Option<VenueMessage>,
    },
    /// The remote gRPC stream ended with its final status code (including zero
    /// for a clean transport completion, which still ends live continuity).
    #[error("trade-event gRPC stream ended (status {status})")]
    GrpcStatus {
        /// Exact gRPC status code.
        status: u32,
        /// Redacted gRPC message if supplied.
        message: Option<VenueMessage>,
        /// Observed HTTP response status.
        http_status: u16,
        /// Request ID from the initial HTTP response headers, if supplied.
        request_id: Option<VenueMessage>,
        /// Provider retry timing from the initial HTTP response headers.
        retry_after: Option<Duration>,
        /// Request ID observed separately in final trailers, if supplied.
        trailer_request_id: Option<VenueMessage>,
        /// Provider retry timing separately observed in final trailers.
        trailer_retry_after: Option<Duration>,
    },
    /// gRPC transport ended without required final status evidence.
    #[error("trade-event gRPC status trailer missing or malformed")]
    MissingGrpcStatus {
        /// Observed HTTP response status.
        http_status: u16,
        /// Request ID from the initial HTTP response headers, if supplied.
        request_id: Option<VenueMessage>,
        /// Provider retry timing from the initial HTTP response headers.
        retry_after: Option<Duration>,
        /// Request ID observed separately in final trailers, if supplied.
        trailer_request_id: Option<VenueMessage>,
        /// Provider retry timing separately observed in final trailers.
        trailer_retry_after: Option<Duration>,
    },
    /// gRPC record is compressed using an unsupported encoding.
    #[error("compressed trade-event gRPC messages are unsupported")]
    Compression,
    /// A server control ended the provider subscription.
    #[error("trade-event provider terminated the subscription ({kind:?})")]
    ProviderTerminal {
        /// Documented control category.
        kind: TradeEventTerminalKind,
        /// Frame metadata known when the subscription stopped.
        metadata: Box<TradeEventMetadata>,
        /// Untrusted redacted provider reason, if supplied.
        reason: Option<VenueMessage>,
    },
    /// The server sent an undocumented event kind; no business outcome is
    /// inferred. Numeric kind is retained if available.
    #[error("unsupported trade-event type ({code:?})")]
    UnknownEvent {
        /// Raw numeric event kind when supplied.
        code: Option<u32>,
        /// SSE event name when supplied, redacted by default.
        event: Option<VenueMessage>,
        /// Independently decoded correlation evidence from the event envelope.
        metadata: Option<Box<TradeEventMetadata>>,
    },
    /// The response record was malformed.
    #[error("malformed trade-event field: {field}")]
    Malformed {
        /// Safe protocol field name, not its value.
        field: &'static str,
        /// Independently decoded envelope fields, if an envelope was available.
        metadata: Option<Box<TradeEventMetadata>>,
    },
    /// Received order account did not match any requested account.
    #[error("trade-event order account did not match subscription")]
    AccountMismatch,
    /// A stream ended with an incomplete record while also returning a
    /// transport boundary. Both pieces of evidence are preserved.
    #[error("trade-event framing failed at transport end: {framing}")]
    FramingAtEnd {
        /// Typed framing failure.
        #[source]
        framing: Box<TradeEventError>,
        /// Actual observed stream end, including gRPC status if available.
        transport: Box<TradeEventError>,
    },
    /// The stream closed or disconnected. Previously accepted records remain
    /// available in source order before the terminal failure.
    #[error("trade-event transport ended")]
    StreamEnded,
    /// Internal H2 owner state was absent when the operation required it.
    #[error("trade-event transport owner invariant violated")]
    TransportInvariant,
    /// Memory allocation failed while retaining a wire message or event.
    #[error("trade-event allocation failed")]
    Allocation,
    /// Local sequence could no longer be represented.
    #[error("trade-event ingress sequence exhausted")]
    SequenceExhausted,
}

impl From<Error> for TradeEventError {
    fn from(error: Error) -> Self {
        Self::Client(Box::new(error))
    }
}

impl From<h2::Error> for TradeEventError {
    fn from(error: h2::Error) -> Self {
        if let Some(error) = error.get_io() {
            return Self::Io { kind: error.kind() };
        }
        Self::Http2 {
            reason: error.reason().map(u32::from),
        }
    }
}
