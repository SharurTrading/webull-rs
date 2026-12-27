// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Single-attempt order mutation result attribution and failure classification.

use std::fmt;

use serde::{
    Deserialize, Deserializer,
    de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use thiserror::Error as ThisError;

use crate::{
    DecodeFailure, Error, RateLimitKind, TransportFailure, VenueMessage, client::AdmissionClass,
    trading_account::AccountId,
};

use super::{ClientOrderId, OrderId};

/// Caller-selected order mutation admission. The caller classifies a close or
/// otherwise exit-critical request from its own accepted position state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OrderAdmission {
    /// Ordinary mutation admission, respecting the reserved exit capacity.
    Ordinary,
    /// Exit admission, which may use the reserved capacity. Must be selected
    /// only for exit-critical orders by the consuming application.
    Exit,
}

impl From<OrderAdmission> for AdmissionClass {
    fn from(value: OrderAdmission) -> Self {
        match value {
            OrderAdmission::Ordinary => Self::Ordinary(RateLimitKind::OrderMutation),
            OrderAdmission::Exit => Self::Exit,
        }
    }
}

/// Identity of the individual native order mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OrderMutation {
    /// Submit a normal equity order.
    Place,
    /// Modify an existing normal equity order in place.
    Replace,
    /// Request cancellation of an existing normal equity order.
    Cancel,
}

/// Classification of a failed order attempt. None of these results implicitly
/// authorizes automatic submission or a retry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OrderDisposition {
    /// Local refusal or connection failure before any signed request was sent.
    Unsent,
    /// A complete response with a documented definitive refusal status and code.
    Rejected,
    /// Incomplete matching acknowledgment evidence. Some identity evidence was
    /// observed, but the complete order outcome is not established.
    PartialAcknowledgment,
    /// The request may have reached the venue; resolve uncertainty with venue reads.
    Ambiguous,
}

/// A complete, identity-checked HTTP 200 provider acknowledgment for one order.
/// An acknowledgment confirms the request was accepted, not that a trade has
/// filled, a replacement has become effective, or cancellation has completed.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderAcknowledgment {
    /// Caller identity echoed by the provider and validated against the request.
    pub client_order_id: ClientOrderId,
    /// Provider order identity reported for this request.
    pub order_id: OrderId,
}

/// Whether a complete HTTP acknowledgment payload was available as an object.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum AcknowledgmentBodyState {
    /// No complete response body was observed or available for decoding.
    #[default]
    Unobserved,
    /// The complete payload was a JSON object.
    Object,
    /// The complete payload could not be decoded as the required object.
    Invalid(DecodeFailure),
}

/// Presence and authority of an individual acknowledgment field.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum AcknowledgmentFieldState {
    /// The object did not contain the field.
    #[default]
    Absent,
    /// Exactly one valid field was observed.
    Valid,
    /// The field was present but malformed, including explicit nulls.
    Malformed,
    /// The field appeared more than once and cannot establish authority.
    Duplicate,
}

/// Partial or inconsistent identity evidence from an otherwise unsuccessful
/// mutation decode. Reported identifiers are never substituted into the
/// caller's authoritative order identity.
#[derive(Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderAcknowledgmentEvidence {
    /// State of the complete response body, if observed.
    pub body_state: AcknowledgmentBodyState,
    /// Valid, unique client ID reported in the body, even when it differs from the caller's ID.
    pub client_order_id: Option<ClientOrderId>,
    /// Presence and authority of the client identity field.
    pub client_order_id_state: AcknowledgmentFieldState,
    /// All valid client IDs observed when the identity field was repeated.
    /// None of these duplicate values is treated as authoritative.
    pub duplicate_client_order_ids: Vec<ClientOrderId>,
    /// Valid, unique provider order ID reported in the body.
    pub order_id: Option<OrderId>,
    /// Presence and authority of the venue identity field.
    pub order_id_state: AcknowledgmentFieldState,
    /// All valid provider IDs observed when the identity field was repeated.
    pub duplicate_order_ids: Vec<OrderId>,
    /// Canonical remote error code, present independently of its alias.
    pub error_code: Option<VenueMessage>,
    /// Presence and authority of the canonical error code field.
    pub error_code_state: AcknowledgmentFieldState,
    /// Valid canonical code strings reported in repeated code fields.
    pub duplicate_error_codes: Vec<VenueMessage>,
    /// Alternate remote error code from `code`, redacted in formatting.
    pub alternate_error_code: Option<VenueMessage>,
    /// Presence and authority of the alternate error code field.
    pub alternate_error_code_state: AcknowledgmentFieldState,
    /// Valid alternate code strings reported in repeated alias fields.
    pub duplicate_alternate_error_codes: Vec<VenueMessage>,
}

/// Typed failed native order attempt. The original account and client order
/// identity are retained across every pre-send failure and ambiguous outcome.
/// The underlying error preserves HTTP status, request ID, retry delay, and
/// provider code as available; sensitive server evidence stays redacted.
#[derive(Debug, ThisError)]
#[error("{operation:?} order attempt: {disposition:?}: {source}")]
pub struct OrderMutationError {
    operation: OrderMutation,
    account_id: AccountId,
    client_order_id: ClientOrderId,
    disposition: OrderDisposition,
    evidence: Box<OrderAcknowledgmentEvidence>,
    #[source]
    source: Box<Error>,
}

impl OrderMutationError {
    pub(super) fn new(
        operation: OrderMutation,
        account_id: &AccountId,
        client_order_id: &ClientOrderId,
        evidence: OrderAcknowledgmentEvidence,
        source: Error,
    ) -> Self {
        let disposition = classify(client_order_id, &evidence, &source);
        Self {
            operation,
            account_id: account_id.clone(),
            client_order_id: client_order_id.clone(),
            disposition,
            evidence: Box::new(evidence),
            source: Box::new(source),
        }
    }
    /// Identity of the attempted operation.
    #[must_use]
    pub const fn operation(&self) -> OrderMutation {
        self.operation
    }
    /// The account passed by the caller.
    #[must_use]
    pub fn account_id(&self) -> &AccountId {
        &self.account_id
    }
    /// The original client order identity passed by the caller.
    #[must_use]
    pub fn client_order_id(&self) -> &ClientOrderId {
        &self.client_order_id
    }
    /// Outcome classification, based only on documented evidence.
    #[must_use]
    pub const fn disposition(&self) -> OrderDisposition {
        self.disposition
    }
    /// Explicit provider identity evidence, potentially partial or inconsistent.
    #[must_use]
    pub fn evidence(&self) -> &OrderAcknowledgmentEvidence {
        &self.evidence
    }
    /// Underlying typed transport, admission, HTTP, or decode error.
    #[must_use]
    pub fn source_error(&self) -> &Error {
        &self.source
    }
}

fn classify(
    client_order_id: &ClientOrderId,
    evidence: &OrderAcknowledgmentEvidence,
    source: &Error,
) -> OrderDisposition {
    let no_identity_fields = evidence.body_state == AcknowledgmentBodyState::Object
        && evidence.client_order_id_state == AcknowledgmentFieldState::Absent
        && evidence.order_id_state == AcknowledgmentFieldState::Absent;
    match source {
        Error::Configuration(_)
        | Error::Validation(_)
        | Error::Encode { .. }
        | Error::OrderGuardRefused
        | Error::Signing
        | Error::Randomness
        | Error::RateLimitExceeded { .. }
        | Error::AuthenticationRequired
        | Error::TokenExpired { .. }
        | Error::Transport {
            category:
                TransportFailure::ResolutionFailed(_)
                | TransportFailure::ConnectionTimeout
                | TransportFailure::ConnectionFailed,
            ..
        } => OrderDisposition::Unsent,
        Error::Http { status: 401, .. }
            if no_identity_fields && source.canonical_error_code() == Some("UNAUTHORIZED") =>
        {
            OrderDisposition::Rejected
        }
        Error::Http { status: 417, .. }
            if no_identity_fields
                && source.canonical_error_code() == Some("OPENAPI_NO_NIGHT_TRADING_TIME") =>
        {
            OrderDisposition::Rejected
        }
        Error::HttpDecode {
            status: 200,
            source,
            ..
        } if matches!(
            source.as_ref(),
            Error::Decode {
                failure: DecodeFailure::MissingField("client_order_id" | "order_id")
                    | DecodeFailure::InvalidField("client_order_id" | "order_id"),
                ..
            }
        ) && evidence.error_code_state == AcknowledgmentFieldState::Absent
            && evidence.alternate_error_code_state == AcknowledgmentFieldState::Absent
            && evidence.client_order_id_state != AcknowledgmentFieldState::Duplicate
            && evidence.order_id_state != AcknowledgmentFieldState::Duplicate
            && evidence
                .client_order_id
                .as_ref()
                .is_none_or(|observed| observed == client_order_id)
            && (evidence.client_order_id.is_some() ^ evidence.order_id.is_some()) =>
        {
            OrderDisposition::PartialAcknowledgment
        }
        _ => OrderDisposition::Ambiguous,
    }
}

// A malformed field must not erase valid evidence in a different field. Walk
// non-text values without allocating an arbitrary JSON tree.
trait AckIdentity: Sized {
    fn from_wire(value: &str) -> Option<Self>;
}
impl AckIdentity for ClientOrderId {
    fn from_wire(value: &str) -> Option<Self> {
        Self::new(value).ok()
    }
}
impl AckIdentity for OrderId {
    fn from_wire(value: &str) -> Option<Self> {
        Self::new(value).ok()
    }
}
impl AckIdentity for VenueMessage {
    fn from_wire(value: &str) -> Option<Self> {
        Some(Self::new(value.to_owned()))
    }
}

struct AckField<T>(Option<T>);
impl<'de, T: AckIdentity> Deserialize<'de> for AckField<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: AckIdentity> Visitor<'de> for FieldVisitor<T> {
            type Value = AckField<T>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an acknowledgment identity string")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(AckField(T::from_wire(value)))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(AckField(None))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(AckField(None))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(AckField(None))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(AckField(None))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(AckField(None))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(AckField(None))
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(AckField(None))
            }
        }
        deserializer.deserialize_any(FieldVisitor(std::marker::PhantomData))
    }
}

// Distinguish absence, one malformed/valid value, and multiple occurrences.
// On a duplicate retain valid reported values separately from authoritative IDs.
#[derive(Default)]
enum ObservedField<T> {
    #[default]
    Absent,
    Single(Option<T>),
    Duplicate(Vec<T>),
}

impl<T> ObservedField<T> {
    fn push(&mut self, value: Option<T>) {
        *self = match std::mem::take(self) {
            Self::Absent => Self::Single(value),
            Self::Single(previous) => Self::Duplicate(previous.into_iter().chain(value).collect()),
            Self::Duplicate(mut values) => {
                values.extend(value);
                Self::Duplicate(values)
            }
        };
    }

    fn into_parts(self) -> (AcknowledgmentFieldState, Option<T>, Vec<T>) {
        match self {
            Self::Absent => (AcknowledgmentFieldState::Absent, None, Vec::new()),
            Self::Single(None) => (AcknowledgmentFieldState::Malformed, None, Vec::new()),
            Self::Single(Some(value)) => (AcknowledgmentFieldState::Valid, Some(value), Vec::new()),
            Self::Duplicate(values) => (AcknowledgmentFieldState::Duplicate, None, values),
        }
    }
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum AckKey {
    ClientOrderId,
    OrderId,
    ErrorCode,
    Code,
    #[serde(other)]
    Other,
}

#[derive(Default)]
struct AckWire {
    client_order_id: ObservedField<ClientOrderId>,
    order_id: ObservedField<OrderId>,
    error_code: ObservedField<VenueMessage>,
    code: ObservedField<VenueMessage>,
}

impl<'de> Deserialize<'de> for AckWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AckVisitor;
        impl<'de> Visitor<'de> for AckVisitor {
            type Value = AckWire;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a named-field acknowledgment object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut wire = AckWire::default();
                while let Some(key) = map.next_key::<AckKey>()? {
                    match key {
                        AckKey::ClientOrderId => wire
                            .client_order_id
                            .push(map.next_value::<AckField<ClientOrderId>>()?.0),
                        AckKey::OrderId => {
                            wire.order_id.push(map.next_value::<AckField<OrderId>>()?.0);
                        }
                        AckKey::ErrorCode => wire
                            .error_code
                            .push(map.next_value::<AckField<VenueMessage>>()?.0),
                        AckKey::Code => wire
                            .code
                            .push(map.next_value::<AckField<VenueMessage>>()?.0),
                        AckKey::Other => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(wire)
            }
        }
        deserializer.deserialize_map(AckVisitor)
    }
}

/// Preserve any independently valid identities from a complete response body,
/// including non-200 responses. A malformed whole payload never establishes
/// authoritative absence or acceptance.
pub(super) fn observe_ack(body: &[u8]) -> OrderAcknowledgmentEvidence {
    match serde_json::from_slice::<AckWire>(body) {
        Ok(wire) => {
            let (client_order_id_state, client_order_id, duplicate_client_order_ids) =
                wire.client_order_id.into_parts();
            let (order_id_state, order_id, duplicate_order_ids) = wire.order_id.into_parts();
            let (error_code_state, error_code, duplicate_error_codes) =
                wire.error_code.into_parts();
            let (alternate_error_code_state, alternate_error_code, duplicate_alternate_error_codes) =
                wire.code.into_parts();
            OrderAcknowledgmentEvidence {
                body_state: AcknowledgmentBodyState::Object,
                client_order_id_state,
                client_order_id,
                duplicate_client_order_ids,
                order_id_state,
                order_id,
                duplicate_order_ids,
                error_code_state,
                error_code,
                duplicate_error_codes,
                alternate_error_code_state,
                alternate_error_code,
                duplicate_alternate_error_codes,
            }
        }
        Err(error) => OrderAcknowledgmentEvidence {
            body_state: AcknowledgmentBodyState::Invalid(if error.is_data() {
                DecodeFailure::UnexpectedShape
            } else {
                DecodeFailure::Json
            }),
            ..OrderAcknowledgmentEvidence::default()
        },
    }
}

/// Decodes the explicitly documented two-ID acknowledgment; missing,
/// duplicated, malformed or mismatched authority is a typed HTTP decode
/// failure with independently observed identity evidence.
pub(super) fn decode_ack(
    operation: &'static str,
    body: &[u8],
    expected: &ClientOrderId,
    evidence: &mut OrderAcknowledgmentEvidence,
) -> Result<OrderAcknowledgment, Error> {
    *evidence = observe_ack(body);
    if let AcknowledgmentBodyState::Invalid(failure) = evidence.body_state {
        return Err(Error::Decode { operation, failure });
    }
    let has_error = evidence.error_code_state != AcknowledgmentFieldState::Absent
        || evidence.alternate_error_code_state != AcknowledgmentFieldState::Absent;
    match (evidence.client_order_id.take(), evidence.order_id.take()) {
        (Some(client_order_id), Some(order_id)) if !has_error && &client_order_id == expected => {
            Ok(OrderAcknowledgment {
                client_order_id,
                order_id,
            })
        }
        (client_order_id, order_id) => {
            let failure = if has_error {
                DecodeFailure::InvalidField("error_code")
            } else if evidence.client_order_id_state == AcknowledgmentFieldState::Absent {
                DecodeFailure::MissingField("client_order_id")
            } else if client_order_id.as_ref() != Some(expected) {
                DecodeFailure::InvalidField("client_order_id")
            } else if evidence.order_id_state == AcknowledgmentFieldState::Absent {
                DecodeFailure::MissingField("order_id")
            } else {
                DecodeFailure::InvalidField("order_id")
            };
            evidence.client_order_id = client_order_id;
            evidence.order_id = order_id;
            Err(Error::Decode { operation, failure })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolver_failure_is_classified_as_unsent() {
        let account =
            AccountId::new("fixture-account").unwrap_or_else(|error| panic!("account: {error}"));
        let order =
            ClientOrderId::new("fixture-order").unwrap_or_else(|error| panic!("order: {error}"));
        let source = Error::Transport {
            operation: "place_order",
            category: TransportFailure::ResolutionFailed(crate::ResolveError::MissingResolver),
        };
        let error = OrderMutationError::new(
            OrderMutation::Place,
            &account,
            &order,
            OrderAcknowledgmentEvidence::default(),
            source,
        );
        assert_eq!(error.disposition(), OrderDisposition::Unsent);
        assert_eq!(error.client_order_id(), &order);
    }
}
