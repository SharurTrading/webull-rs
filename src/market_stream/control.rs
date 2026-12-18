// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Retained single-attempt HTTP control outcomes for an MQTT generation.

use std::{future::Future, pin::Pin};

use crate::{Error, TransportFailure};

use super::MarketStreamError;

/// The result of a subscription control retained when its caller stopped
/// polling. It belongs to the original MQTT session.
#[derive(Debug)]
#[non_exhaustive]
pub struct MarketControlOutcome {
    /// MQTT generation targeted by the original HTTP request.
    pub session_id: String,
    /// Operation identity used by the signed HTTP transport.
    pub operation: &'static str,
    /// Original HTTP result, including interruption or uncertainty evidence.
    pub result: Result<(), MarketStreamError>,
}

pub(super) type ControlFuture = Pin<Box<dyn Future<Output = Result<(), Error>> + Send>>;

pub(super) struct PendingControl {
    pub(super) operation: &'static str,
    pub(super) progress: ControlProgress,
}

pub(super) enum ControlProgress {
    Waiting(ControlFuture),
    Complete(Result<(), MarketStreamError>),
}

/// Only a proven unsent attempt or the exact documented refusal status/code
/// establishes that the control cannot still change the remote session.
/// See the AU subscribe/unsubscribe references:
/// <https://developer.webull.com.au/apis/docs/reference/subscribe.md>
/// <https://developer.webull.com.au/apis/docs/reference/unsubscribe.md>
pub(super) fn is_ambiguous(source: &Error) -> bool {
    match source {
        Error::Configuration(_)
        | Error::Validation(_)
        | Error::Encode { .. }
        | Error::Signing
        | Error::Randomness
        | Error::RateLimitExceeded { .. }
        | Error::AuthenticationRequired
        | Error::StreamGenerationClosed
        | Error::TokenExpired { .. }
        | Error::Transport {
            category:
                TransportFailure::ResolutionFailed(_)
                | TransportFailure::ConnectionTimeout
                | TransportFailure::ConnectionFailed,
            ..
        } => false,
        Error::Http { status: 401, .. }
            if source.canonical_error_code() == Some("UNAUTHORIZED") =>
        {
            false
        }
        Error::Http { status: 417, .. }
            if source.canonical_error_code() == Some("INVALID_PARAMETER") =>
        {
            false
        }
        _ => true,
    }
}
