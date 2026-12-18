// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Exact market data decoding without JSON-number coercion.

use std::{collections::BTreeMap, fmt};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, Visitor},
};

use super::{HistoricalBarSessions, TradingSession, TradingSessions};
use crate::core::wire::ExactDecimal;
pub(super) use crate::core::wire::{
    decimal, decode_object, decode_objects, objects, optional_decimal, optional_objects,
};
use crate::{Decimal, Timestamp};

pub(super) fn decimal_map<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<Decimal, Decimal>, D::Error> {
    struct DecimalMapVisitor;
    impl<'de> Visitor<'de> for DecimalMapVisitor {
        type Value = BTreeMap<Decimal, Decimal>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object mapping decimal prices to string quantities")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut result = BTreeMap::new();
            while let Some((ExactDecimal(price), ExactDecimal(size))) = map.next_entry()? {
                if result.insert(price, size).is_some() {
                    return Err(de::Error::custom("duplicate footprint price"));
                }
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(DecimalMapVisitor)
}

fn parse_milliseconds<E: de::Error>(millis: i64) -> Result<Timestamp, E> {
    Timestamp::from_millisecond(millis).map_err(|_| E::custom("invalid millisecond timestamp"))
}

#[derive(Deserialize)]
#[serde(transparent)]
struct Milliseconds(#[serde(deserialize_with = "number_milliseconds")] Timestamp);

fn number_milliseconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
    parse_milliseconds(i64::deserialize(deserializer)?)
}

pub(super) fn optional_number_milliseconds<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    Option::<Milliseconds>::deserialize(deserializer).map(|value| value.map(|millis| millis.0))
}

struct MillisecondVisitor;

impl Visitor<'_> for MillisecondVisitor {
    type Value = Timestamp;
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an exact Unix millisecond timestamp")
    }
    fn visit_str<E: de::Error>(self, value: &str) -> Result<Timestamp, E> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(E::custom("invalid millisecond timestamp"));
        }
        let millis = value
            .parse::<i64>()
            .map_err(|_| E::custom("invalid millisecond timestamp"))?;
        parse_milliseconds(millis)
    }
    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Timestamp, E> {
        parse_milliseconds(value)
    }
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Timestamp, E> {
        parse_milliseconds(
            i64::try_from(value).map_err(|_| E::custom("invalid millisecond timestamp"))?,
        )
    }
}

pub(super) fn string_milliseconds<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Timestamp, D::Error> {
    deserializer.deserialize_str(MillisecondVisitor)
}

/// Quote reference strings and live integer timestamp observations both use
/// exact Unix milliseconds. Floating point and other shapes are refused.
pub(super) fn quote_milliseconds<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Timestamp, D::Error> {
    deserializer.deserialize_any(MillisecondVisitor)
}

/// Higher-interval bars can explicitly report an empty session instead of a
/// session selection. Preserve that evidence without inventing a session.
pub(super) fn historical_sessions<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HistoricalBarSessions, D::Error> {
    struct SessionVisitor;
    impl Visitor<'_> for SessionVisitor {
        type Value = HistoricalBarSessions;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an empty or comma-delimited session string")
        }
        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            if value.is_empty() {
                Ok(HistoricalBarSessions::Empty)
            } else {
                TradingSessions::deserialize(de::value::StrDeserializer::<E>::new(value))
                    .map(HistoricalBarSessions::Reported)
            }
        }
    }
    deserializer.deserialize_str(SessionVisitor)
}

/// Optional only by omission: a present unknown, empty, or null trading
/// session is invalid evidence regardless of regional field presence rules.
pub(super) fn present_trading_session<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<TradingSession>, D::Error> {
    TradingSession::deserialize(deserializer).map(Some)
}

#[expect(
    clippy::ref_option,
    reason = "serde serialize_with supplies a reference to the field type"
)]
pub(super) fn optional_timestamp_milliseconds<S: Serializer>(
    timestamp: &Option<Timestamp>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    timestamp
        .map(Timestamp::as_millisecond)
        .serialize(serializer)
}

/// AU bars/footprints examples use an offset-bearing ISO-8601 string with a
/// compact (`+0000`) offset. Historical-bar prose also names Unix milliseconds.
/// Accept string-valued milliseconds and both documented offset spellings.
pub(super) fn bar_timestamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Timestamp, D::Error> {
    struct TimestampVisitor;
    impl Visitor<'_> for TimestampVisitor {
        type Value = Timestamp;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an offset-bearing bar timestamp")
        }
        fn visit_str<E: de::Error>(self, value: &str) -> Result<Timestamp, E> {
            if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
                let millis = value
                    .parse::<i64>()
                    .map_err(|_| E::custom("invalid millisecond bar timestamp"))?;
                return parse_milliseconds(millis);
            }
            value
                .parse::<Timestamp>()
                .or_else(|_| {
                    jiff::fmt::strtime::parse("%Y-%m-%dT%H:%M:%S%.f%z", value)
                        .and_then(|parsed| parsed.to_timestamp())
                })
                .map_err(|_| E::custom("invalid bar timestamp"))
        }
    }
    deserializer.deserialize_str(TimestampVisitor)
}
