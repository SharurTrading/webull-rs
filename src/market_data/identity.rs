// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Provider-native market identities and session filters.

use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, Visitor},
};
use thiserror::Error;

/// An invalid market data request argument, rejected locally.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum MarketDataRequestError {
    /// A symbol is empty or contains a character that cannot be used in a symbol list.
    #[error("invalid stock symbol")]
    Symbol,
    /// An instrument ID is empty or contains whitespace or control characters.
    #[error("invalid instrument id")]
    InstrumentId,
    /// A market participant ID is empty or contains whitespace or control characters.
    #[error("invalid market participant id")]
    MarketParticipantId,
    /// A broker ID is empty or contains whitespace or control characters.
    #[error("invalid broker id")]
    BrokerId,
    /// A symbol list is empty or exceeds the route's published maximum.
    #[error("symbol list must contain 1 to {max} symbols")]
    SymbolCount {
        /// Published maximum for this operation.
        max: usize,
    },
    /// A symbol occurs more than once in the request.
    #[error("duplicate stock symbol")]
    DuplicateSymbol,
    /// A session filter contains no trading sessions.
    #[error("trading sessions must be non-empty")]
    EmptySessions,
    /// A trading session occurs more than once in the request.
    #[error("duplicate trading session")]
    DuplicateSession,
    /// The footprint route explicitly excludes overnight session queries.
    #[error("footprint queries do not support the overnight session")]
    FootprintOvernight,
    /// A tick or bar count is outside the route's published limit.
    #[error("count must be between 1 and {max}")]
    Count {
        /// Published maximum for this operation and interval.
        max: u16,
    },
    /// A quote depth is outside the supported US stock depth range.
    #[error("quote depth must be between 1 and 50")]
    Depth,
    /// A historical-bar time bound would lose sub-millisecond precision.
    #[error("historical bar timestamps must have exact millisecond precision")]
    TimePrecision,
    /// The start of the historical-bar time range is after its end.
    #[error("historical bar start time is after end time")]
    TimeRange,
    /// The paired minute-bar time bounds exceed the published 180-day maximum.
    #[error("historical minute bar range exceeds 180 days")]
    MinuteBarRange,
    /// The paired daily-bar time bounds exceed the published five-year maximum.
    #[error("historical daily bar range exceeds five calendar years")]
    DailyBarRange,
}

/// Asset categories for the common US stock and ETF products. Individual
/// regional references may restrict an operation to US stocks.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum StockCategory {
    /// US equity (`US_STOCK`).
    #[serde(rename = "US_STOCK")]
    UsStock,
    /// US ETF (`US_ETF`).
    #[serde(rename = "US_ETF")]
    UsEtf,
}

impl StockCategory {
    /// Returns the exact Webull request value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UsStock => "US_STOCK",
            Self::UsEtf => "US_ETF",
        }
    }
}

/// An exact, non-empty US stock or ETF symbol suitable for a comma-delimited
/// symbol filter. No case conversion or normalization is performed.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct StockSymbol(String);

impl StockSymbol {
    /// Validates a symbol without inventing undocumented symbol spelling rules.
    ///
    /// # Errors
    ///
    /// Returns [`MarketDataRequestError::Symbol`] for an empty value, whitespace,
    /// a non-ASCII graphic character, or a comma/JSON list delimiter.
    pub fn new(input: impl AsRef<str>) -> Result<Self, MarketDataRequestError> {
        let input = input.as_ref();
        if input.is_empty() || !input.bytes().all(Self::valid_byte) {
            return Err(MarketDataRequestError::Symbol);
        }
        Ok(Self(input.to_owned()))
    }

    pub(crate) const fn valid_byte(byte: u8) -> bool {
        byte.is_ascii_graphic() && !matches!(byte, b',' | b'[' | b']' | b'"' | b'\\')
    }

    /// Returns the exact symbol spelling.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for StockSymbol {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SymbolVisitor;
        impl Visitor<'_> for SymbolVisitor {
            type Value = StockSymbol;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a non-empty stock symbol")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                StockSymbol::new(value).map_err(E::custom)
            }
        }
        deserializer.deserialize_str(SymbolVisitor)
    }
}

/// An opaque Webull instrument ID. Its original spelling is retained, including
/// leading zeroes; it is never converted to a numeric identifier.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct InstrumentId(String);

impl InstrumentId {
    /// Creates a non-empty, whitespace-free instrument ID.
    ///
    /// # Errors
    ///
    /// Returns [`MarketDataRequestError::InstrumentId`] for empty or non-graphic
    /// ASCII input.
    pub fn new(input: impl AsRef<str>) -> Result<Self, MarketDataRequestError> {
        let input = input.as_ref();
        if !valid_opaque_identity(input) {
            return Err(MarketDataRequestError::InstrumentId);
        }
        Ok(Self(input.to_owned()))
    }

    /// Returns the exact provider identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for InstrumentId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InstrumentVisitor;
        impl Visitor<'_> for InstrumentVisitor {
            type Value = InstrumentId;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a non-empty instrument identifier")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                InstrumentId::new(value).map_err(E::custom)
            }
        }
        deserializer.deserialize_str(InstrumentVisitor)
    }
}

/// Documented US trading sessions. The provider's session value does not
/// establish any particular wall-clock range or exchange calendar.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum TradingSession {
    /// Pre-market (`PRE`).
    #[serde(rename = "PRE")]
    Pre,
    /// Regular trading hours (`RTH`).
    #[serde(rename = "RTH")]
    Rth,
    /// After-hours (`ATH`).
    #[serde(rename = "ATH")]
    Ath,
    /// Overnight (`OVN`).
    #[serde(rename = "OVN")]
    Ovn,
}

impl TradingSession {
    /// Returns the exact Webull session value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pre => "PRE",
            Self::Rth => "RTH",
            Self::Ath => "ATH",
            Self::Ovn => "OVN",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "PRE" => Some(Self::Pre),
            "RTH" => Some(Self::Rth),
            "ATH" => Some(Self::Ath),
            "OVN" => Some(Self::Ovn),
            _ => None,
        }
    }
}

/// A non-empty session selection, serialized as one comma-delimited Webull
/// field. Source ordering is preserved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TradingSessions(Vec<TradingSession>);

impl TradingSessions {
    /// Validates a session selection.
    ///
    /// # Errors
    ///
    /// Empty or duplicate selections are refused.
    pub fn new(sessions: &[TradingSession]) -> Result<Self, MarketDataRequestError> {
        if sessions.is_empty() {
            return Err(MarketDataRequestError::EmptySessions);
        }
        if sessions
            .iter()
            .enumerate()
            .any(|(index, session)| sessions[..index].contains(session))
        {
            return Err(MarketDataRequestError::DuplicateSession);
        }
        Ok(Self(sessions.to_vec()))
    }

    /// Returns the selected sessions in source order.
    #[must_use]
    pub fn as_slice(&self) -> &[TradingSession] {
        &self.0
    }

    /// Encodes the exact comma-delimited value used by Webull.
    #[must_use]
    pub fn as_wire(&self) -> String {
        self.0
            .iter()
            .map(|session| session.as_str())
            .collect::<Vec<_>>()
            .join(",")
    }
}

impl Serialize for TradingSessions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.as_wire())
    }
}

impl<'de> Deserialize<'de> for TradingSessions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SessionsVisitor;
        impl Visitor<'_> for SessionsVisitor {
            type Value = TradingSessions;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a comma-delimited US trading session selection")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                let sessions = value
                    .split(',')
                    .map(|session| {
                        TradingSession::parse(session)
                            .ok_or_else(|| E::custom("unrecognized trading session"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                TradingSessions::new(&sessions).map_err(E::custom)
            }
        }
        deserializer.deserialize_str(SessionsVisitor)
    }
}

/// An opaque Webull market participant identifier, preserving its spelling.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[serde(try_from = "String")]
pub struct MarketParticipantId(String);

impl MarketParticipantId {
    /// Validates an identifier without normalizing it.
    ///
    /// # Errors
    ///
    /// Empty or non-graphic ASCII identifiers are refused.
    pub fn new(input: impl AsRef<str>) -> Result<Self, MarketDataRequestError> {
        let input = input.as_ref();
        if !valid_opaque_identity(input) {
            return Err(MarketDataRequestError::MarketParticipantId);
        }
        Ok(Self(input.to_owned()))
    }

    /// Returns the exact provider identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for MarketParticipantId {
    type Error = MarketDataRequestError;

    fn try_from(input: String) -> Result<Self, Self::Error> {
        if !valid_opaque_identity(&input) {
            return Err(MarketDataRequestError::MarketParticipantId);
        }
        Ok(Self(input))
    }
}

/// An opaque Webull broker identifier, preserving its spelling.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[serde(try_from = "String")]
pub struct BrokerId(String);

impl BrokerId {
    /// Validates an identifier without normalizing it.
    ///
    /// # Errors
    ///
    /// Empty or non-graphic ASCII identifiers are refused.
    pub fn new(input: impl AsRef<str>) -> Result<Self, MarketDataRequestError> {
        let input = input.as_ref();
        if !valid_opaque_identity(input) {
            return Err(MarketDataRequestError::BrokerId);
        }
        Ok(Self(input.to_owned()))
    }

    /// Returns the exact provider identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BrokerId {
    type Error = MarketDataRequestError;

    fn try_from(input: String) -> Result<Self, Self::Error> {
        if !valid_opaque_identity(&input) {
            return Err(MarketDataRequestError::BrokerId);
        }
        Ok(Self(input))
    }
}

fn valid_opaque_identity(input: &str) -> bool {
    !input.is_empty() && input.bytes().all(|byte| byte.is_ascii_graphic())
}
