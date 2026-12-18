// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

use serde::{Deserialize, Deserializer, de};
use std::time::Duration;
use tokio::time::Instant;
use zeroize::Zeroizing;

use crate::{
    Decimal, Timestamp, VenueMessage,
    market_data::{InstrumentId, StockCategory, StockSymbol},
    trading_account::AccountId,
    trading_orders::{ClientOrderId, OrderId, OrderSide, OrderType},
};

/// Untrusted protocol text owns zeroizing storage from the moment of
/// deserialization, including abandoned or malformed envelopes.
#[derive(Default)]
pub(super) struct SecretText(Zeroizing<String>);
impl SecretText {
    pub(super) fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
    pub(super) fn as_str(&self) -> &str {
        self.0.as_str()
    }
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn into_message(mut self) -> VenueMessage {
        VenueMessage::new(std::mem::take(&mut *self.0))
    }
}
impl<'de> Deserialize<'de> for SecretText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TextVisitor;
        impl de::Visitor<'_> for TextVisitor {
            type Value = SecretText;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a protocol text field")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(SecretText::new(value.to_owned()))
            }
            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(SecretText::new(value))
            }
        }
        deserializer.deserialize_string(TextVisitor)
    }
}

/// The two documented transport channels for the AU order event feed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TradeEventChannel {
    /// Protocol Buffers over gRPC HTTP/2 server streaming.
    Grpc,
    /// JSON server-sent events over an HTTP/2 POST.
    Sse,
}

impl TradeEventChannel {
    pub(super) const fn path(self) -> &'static str {
        match self {
            Self::Grpc => "/grpc.trade.event.EventService/Subscribe",
            Self::Sse => "/subscribe/sse",
        }
    }
}

macro_rules! event_codes {
    ($(#[doc = $doc:literal])+ $name:ident { $($(#[doc = $itemdoc:literal])+ $variant:ident => $wire:literal),+ $(,)? }) => {
        $(#[doc = $doc])+
        #[derive(Debug, Eq, PartialEq)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[doc = $itemdoc])+ $variant,)+
            /// A future provider code without a known business interpretation.
            Unknown(VenueMessage),
        }
        impl $name {
            /// Returns the exact known provider spelling, or `None` for a future code.
            #[must_use]
            pub const fn known_value(&self) -> Option<&'static str> {
                match self { $(Self::$variant => Some($wire),)+ Self::Unknown(_) => None }
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = SecretText::deserialize(deserializer)?;
                if value.is_empty() { return Err(de::Error::custom("empty event code")); }
                Ok(match value.as_str() { $($wire => Self::$variant,)+ _ => Self::Unknown(value.into_message()) })
            }
        }
    }
}

event_codes! {
    /// Exact provider scene type. The scene concerns the reported operation;
    /// consumers reconcile the order state using the event's separate status.
    TradeEventScene {
        /// Partial fill (`FILLED`).
        Filled => "FILLED",
        /// Final fill (`FINAL_FILLED`).
        FinalFilled => "FINAL_FILLED",
        /// Place failed (`PLACE_FAILED`).
        PlaceFailed => "PLACE_FAILED",
        /// Modify succeeded (`MODIFY_SUCCESS`).
        ModifySuccess => "MODIFY_SUCCESS",
        /// Modify failed (`MODIFY_FAILED`).
        ModifyFailed => "MODIFY_FAILED",
        /// Cancel succeeded (`CANCEL_SUCCESS`).
        CancelSuccess => "CANCEL_SUCCESS",
        /// Cancel failed (`CANCEL_FAILED`).
        CancelFailed => "CANCEL_FAILED",
    }
}

event_codes! {
    /// Provider-reported event order status. Events and REST use two different
    /// canceled spellings; both are preserved and neither is silently rewritten.
    EventOrderStatus {
        /// Pending (`PENDING`).
        Pending => "PENDING",
        /// Submitted (`SUBMITTED`).
        Submitted => "SUBMITTED",
        /// Canceled (`CANCELED`), the REST spelling.
        Canceled => "CANCELED",
        /// Cancelled (`CANCELLED`), the event reference spelling.
        Cancelled => "CANCELLED",
        /// Fully filled (`FILLED`).
        Filled => "FILLED",
        /// Failed (`FAILED`).
        Failed => "FAILED",
        /// Partially filled (`PARTIAL_FILLED`).
        PartialFilled => "PARTIAL_FILLED",
    }
}

/// Provider metadata shared by both event transports. A comment-only SSE
/// heartbeat has no JSON envelope, so these fields may be absent. Local
/// sequence is recorded separately and never substitutes for provider IDs.
#[derive(Debug)]
#[non_exhaustive]
pub struct TradeEventMetadata {
    /// Numeric event type when the provider explicitly supplies it.
    pub event_type: Option<u32>,
    /// Provider envelope correlation identifier.
    pub request_id: Option<VenueMessage>,
    /// Server-observed time in Unix milliseconds converted exactly.
    pub timestamp: Option<Timestamp>,
    /// Provider subscription mask or event subscription type.
    pub subscribe_type: Option<u32>,
    /// MIME type of the envelope payload, redacted if provided.
    pub content_type: Option<VenueMessage>,
    /// SSE frame ID, if supplied. Empty documented IDs are retained as empty.
    pub sse_id: Option<VenueMessage>,
    /// SSE retry field, in milliseconds, when supplied; no replay follows.
    pub sse_retry: Option<Duration>,
}

/// Individual fee reported in an event.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct TradeEventFee {
    /// Provider fee category, when supplied.
    #[serde(rename = "type")]
    pub fee_type: Option<String>,
    /// Actual fee collected, when supplied.
    #[serde(default, deserialize_with = "optional_event_decimal")]
    pub actual_value: Option<Decimal>,
    /// Receivable fee, when supplied.
    #[serde(default, deserialize_with = "optional_event_decimal")]
    pub receivable_value: Option<Decimal>,
}

/// Order-status event payload shared across gRPC and SSE channels.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct TradeEventOrder {
    /// Account associated with this event.
    pub account_id: AccountId,
    /// Provider order-event request identifier, distinct from the stream ID.
    #[serde(deserialize_with = "request_id")]
    pub request_id: VenueMessage,
    /// Venue order identifier.
    pub order_id: OrderId,
    /// Caller-assigned client order identifier.
    pub client_order_id: ClientOrderId,
    /// Provider instrument identity.
    pub instrument_id: InstrumentId,
    /// Actual status reported by Webull.
    pub order_status: EventOrderStatus,
    /// Stock or ETF symbol.
    pub symbol: StockSymbol,
    /// Provider security name, if supplied.
    pub short_name: Option<String>,
    /// Total order quantity reported by the provider.
    #[serde(deserialize_with = "event_decimal")]
    pub qty: Decimal,
    /// Fill price reported for the event; zero is preserved.
    #[serde(deserialize_with = "event_decimal")]
    pub filled_price: Decimal,
    /// Filled quantity reported by Webull.
    #[serde(deserialize_with = "event_decimal")]
    pub filled_qty: Decimal,
    /// Observed fill time when present, including provider offset handling.
    #[serde(default, deserialize_with = "optional_timestamp")]
    pub filled_time: Option<Timestamp>,
    /// Order side.
    pub side: OrderSide,
    /// Provider operation scene.
    pub scene_type: TradeEventScene,
    /// AU stock or ETF category.
    pub category: StockCategory,
    /// Order type.
    pub order_type: OrderType,
    /// Actual commission, when supplied.
    #[serde(default, deserialize_with = "optional_event_decimal")]
    pub actual_commission: Option<Decimal>,
    /// Receivable commission, when supplied.
    #[serde(default, deserialize_with = "optional_event_decimal")]
    pub receivable_commission: Option<Decimal>,
    /// Fees when supplied, preserving the distinction between absent and empty.
    #[serde(default, deserialize_with = "optional_fees")]
    pub fees: Option<Vec<TradeEventFee>>,
}

fn optional_fees<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<TradeEventFee>>, D::Error> {
    Option::<Vec<crate::core::wire::Object<TradeEventFee>>>::deserialize(deserializer)
        .map(|fees| fees.map(|fees| fees.into_iter().map(|fee| fee.0).collect()))
}

pub(super) fn request_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<VenueMessage, D::Error> {
    let value = SecretText::deserialize(deserializer)?;
    if value.is_empty() || !value.as_str().bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(de::Error::custom("invalid request identifier"));
    }
    Ok(value.into_message())
}

fn parse_event_decimal(value: &str) -> Option<Decimal> {
    // The official AU event examples include scientific-notation zero
    // `0E-10`. Decimal::from_scientific uses a non-exact mantissa parser;
    // combine the exact mantissa with the exponent using checked integers.
    let Some((base, exponent)) = value.split_once(['E', 'e']) else {
        return Decimal::from_str_exact(value).ok();
    };
    let base = Decimal::from_str_exact(base).ok()?;
    let exponent: i32 = exponent.parse().ok()?;
    let scale = i32::try_from(base.scale()).ok()?.checked_sub(exponent)?;
    let mut mantissa = base.mantissa();
    if scale < 0 {
        let power = scale.unsigned_abs();
        mantissa = mantissa.checked_mul(10_i128.checked_pow(power)?)?;
        Decimal::try_from_i128_with_scale(mantissa, 0).ok()
    } else {
        let mut scale = u32::try_from(scale).ok()?;
        // A value with redundant trailing zeros can be represented exactly
        // at a smaller scale; no significant digit may be discarded.
        while scale > Decimal::MAX_SCALE && mantissa != 0 {
            if mantissa % 10 != 0 {
                return None;
            }
            mantissa /= 10;
            scale -= 1;
        }
        if mantissa == 0 && scale > Decimal::MAX_SCALE {
            scale = Decimal::MAX_SCALE;
        }
        Decimal::try_from_i128_with_scale(mantissa, scale).ok()
    }
}

fn event_decimal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
    struct DecimalText;
    impl de::Visitor<'_> for DecimalText {
        type Value = Decimal;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("exact decimal text")
        }
        fn visit_str<E: de::Error>(self, value: &str) -> Result<Decimal, E> {
            parse_event_decimal(value).ok_or_else(|| E::custom("invalid exact event decimal"))
        }
    }
    deserializer.deserialize_str(DecimalText)
}

#[derive(Deserialize)]
#[serde(transparent)]
struct EventDecimal(#[serde(deserialize_with = "event_decimal")] Decimal);
fn optional_event_decimal<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Decimal>, D::Error> {
    Option::<EventDecimal>::deserialize(deserializer).map(|value| value.map(|decoded| decoded.0))
}

fn optional_timestamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    let value = Option::<SecretText>::deserialize(deserializer)?;
    value
        .map(|value| {
            value
                .as_str()
                .parse::<Timestamp>()
                .or_else(|_| {
                    jiff::fmt::strtime::parse("%Y-%m-%dT%H:%M:%S%.f%z", value.as_str())
                        .and_then(|time| time.to_timestamp())
                })
                .map_err(|_| de::Error::custom("invalid fill timestamp"))
        })
        .transpose()
}

/// Provider event kinds delivered on the order event subscription.
#[derive(Debug)]
#[non_exhaustive]
pub enum TradeEvent {
    /// Positive provider subscription acknowledgement. The reported duration
    /// is in milliseconds, as described by the SDK callbacks.
    SubscriptionAccepted {
        /// Server-reported subscription duration, if supplied.
        duration: Option<Duration>,
    },
    /// Server ping or SSE heartbeat comment. The feed does not document a
    /// client-side application payload response to this control.
    Heartbeat {
        /// Redacted application heartbeat payload, when supplied.
        payload: Option<VenueMessage>,
    },
    /// A complete order-status payload.
    Order(Box<TradeEventOrder>),
}

/// One accepted record with generation-tagged local order and provider evidence.
#[derive(Debug)]
#[non_exhaustive]
pub struct TradeEventRecord {
    /// Unique local generation identity, unrelated to order IDs.
    pub generation: String,
    /// Channel producing this record.
    pub channel: TradeEventChannel,
    /// Local acceptance order, starting at one. The provider supplies no
    /// per-record sequence number or replay ID with which to prove continuity.
    pub sequence: u64,
    /// Local monotonic receipt instant.
    pub received_at: Instant,
    /// Whether a positive acknowledgement has been observed in this generation.
    pub subscription_confirmed: bool,
    /// Provider envelope fields.
    pub metadata: TradeEventMetadata,
    /// The event payload or control.
    pub event: TradeEvent,
}

/// Queue and local progress diagnostics for one execution-event generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct TradeEventDiagnostics {
    /// Accepted records awaiting caller delivery.
    pub queued: usize,
    /// Age of oldest accepted record awaiting caller delivery.
    pub oldest_age: Option<Duration>,
    /// Number of accepted records.
    pub accepted: u64,
    /// Number of delivered records.
    pub delivered: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_exponent_conversion_retains_documented_zero_and_refuses_rounding() {
        let zero = parse_event_decimal("0E-10").expect("documented zero");
        assert_eq!(zero, Decimal::ZERO);
        assert_eq!(zero.scale(), 10);
        assert_eq!(
            parse_event_decimal("1.234e-2"),
            Decimal::from_str_exact("0.01234").ok()
        );
        assert_eq!(
            parse_event_decimal("1.234e4"),
            Decimal::from_str_exact("12340").ok()
        );
        for invalid in [
            "1e-29",
            "79228162514264337593543950336",
            "1.123456789012345678901234567891e1",
            "1e99",
        ] {
            assert_eq!(parse_event_decimal(invalid), None);
        }
        assert!(serde_json::from_str::<EventDecimal>("1.0").is_err());
    }
}
