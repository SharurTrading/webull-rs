// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Market data response models from the regional route reference schemas.

use std::{collections::BTreeMap, fmt};

use serde::{
    Deserialize, Deserializer,
    de::{self, Visitor},
};

use crate::{Decimal, Timestamp};

use super::{
    BrokerId, InstrumentId, MarketParticipantId, StockSymbol, TradingSession, TradingSessions, wire,
};

/// An opaque trade direction from Webull's tick feed. Unrecognized values are
/// retained verbatim rather than being converted into a buy or sell direction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TickSide(String);

impl TickSide {
    /// Returns the provider's original direction value, such as `N`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for TickSide {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SideVisitor;
        impl Visitor<'_> for SideVisitor {
            type Value = TickSide;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a non-empty tick direction")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<TickSide, E> {
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
                    return Err(E::custom("invalid tick direction"));
                }
                Ok(TickSide(value.to_owned()))
            }
        }
        deserializer.deserialize_str(SideVisitor)
    }
}

/// Tick-by-tick trades for a single security.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Ticks {
    /// Provider symbol.
    pub symbol: StockSymbol,
    /// Provider instrument identifier.
    pub instrument_id: InstrumentId,
    /// Individual trades in provider response order.
    #[serde(deserialize_with = "wire::objects")]
    pub result: Vec<Tick>,
}

/// One tick-by-tick transaction. Prices and volumes retain exact wire precision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Tick {
    /// Trade time, decoded from the documented string-valued Unix milliseconds.
    #[serde(deserialize_with = "wire::string_milliseconds")]
    pub time: Timestamp,
    /// Trade price.
    #[serde(deserialize_with = "wire::decimal")]
    pub price: Decimal,
    /// Trade volume.
    #[serde(deserialize_with = "wire::decimal")]
    pub volume: Decimal,
    /// Original trade direction evidence.
    pub side: TickSide,
    /// Trading session reported for this trade. The AU, US and ZA routes
    /// require this field; other regional references omit it.
    #[serde(default, deserialize_with = "wire::present_trading_session")]
    pub trading_session: Option<TradingSession>,
}

/// One real-time snapshot row. Optional fields may be absent when no trade
/// occurred or when the requested session data is unavailable.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Snapshot {
    /// Provider symbol.
    pub symbol: StockSymbol,
    /// Provider instrument identifier, when supplied.
    pub instrument_id: Option<InstrumentId>,
    /// Previous close price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub pre_close: Option<Decimal>,
    /// Price change ratio, as supplied without percentage conversion.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub change_ratio: Option<Decimal>,
    /// Last trade time.
    #[serde(default, deserialize_with = "wire::optional_number_milliseconds")]
    pub last_trade_time: Option<Timestamp>,
    /// Current price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub price: Option<Decimal>,
    /// Regular-session open price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub open: Option<Decimal>,
    /// Intraday close price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub close: Option<Decimal>,
    /// Regular-session high price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub high: Option<Decimal>,
    /// Regular-session low price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub low: Option<Decimal>,
    /// Volume.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub volume: Option<Decimal>,
    /// Price change amount.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub change: Option<Decimal>,
    /// Ask price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ask: Option<Decimal>,
    /// Ask quantity.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ask_size: Option<Decimal>,
    /// Bid price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub bid: Option<Decimal>,
    /// Bid quantity.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub bid_size: Option<Decimal>,
    /// Extended-hours last price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub extend_hour_last_price: Option<Decimal>,
    /// Extended-hours high price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub extend_hour_high: Option<Decimal>,
    /// Extended-hours low price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub extend_hour_low: Option<Decimal>,
    /// Extended-hours change amount.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub extend_hour_change: Option<Decimal>,
    /// Extended-hours change ratio.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub extend_hour_change_ratio: Option<Decimal>,
    /// Extended-hours volume.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub extend_hour_volume: Option<Decimal>,
    /// Extended-hours last trade time.
    #[serde(default, deserialize_with = "wire::optional_number_milliseconds")]
    pub extend_hour_last_trade_time: Option<Timestamp>,
    /// Overnight price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_price: Option<Decimal>,
    /// Overnight high price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_high: Option<Decimal>,
    /// Overnight low price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_low: Option<Decimal>,
    /// Overnight volume.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_volume: Option<Decimal>,
    /// Overnight change amount.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_change: Option<Decimal>,
    /// Overnight change ratio.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_change_ratio: Option<Decimal>,
    /// Overnight last trade time.
    #[serde(default, deserialize_with = "wire::optional_number_milliseconds")]
    pub ovn_last_trade_time: Option<Timestamp>,
    /// Overnight ask price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_ask: Option<Decimal>,
    /// Overnight ask quantity.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_ask_size: Option<Decimal>,
    /// Overnight bid price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_bid: Option<Decimal>,
    /// Overnight bid quantity.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub ovn_bid_size: Option<Decimal>,
    /// Turnover rate, in provider units (US and HK route references).
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub turnover: Option<Decimal>,
    /// Earnings per share (US and HK route references).
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub eps: Option<Decimal>,
    /// Trailing twelve months earnings per share (US and HK route references).
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub eps_ttm: Option<Decimal>,
    /// Shares per lot (US and HK route references).
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub lot_size: Option<Decimal>,
    /// Book value per share (US and HK route references).
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub bps: Option<Decimal>,
}

/// Market-depth snapshot for one stock or ETF, including the original ask and
/// bid level order. Level counts and order attribution depend on permission.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Quotes {
    /// Provider symbol.
    pub symbol: StockSymbol,
    /// Provider instrument ID.
    pub instrument_id: InstrumentId,
    /// Quote time in exact Unix milliseconds (integer or string).
    #[serde(deserialize_with = "wire::quote_milliseconds")]
    pub quote_time: Timestamp,
    /// Ask levels, in provider order.
    #[serde(deserialize_with = "wire::objects")]
    pub asks: Vec<QuoteLevel>,
    /// Bid levels, in provider order.
    #[serde(deserialize_with = "wire::objects")]
    pub bids: Vec<QuoteLevel>,
}

/// One price level on either side of a market-depth response.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct QuoteLevel {
    /// Price at this level.
    #[serde(deserialize_with = "wire::decimal")]
    pub price: Decimal,
    /// Quantity at this level.
    #[serde(deserialize_with = "wire::decimal")]
    pub size: Decimal,
    /// Market participant order details when supplied. An absent field is
    /// distinct from an empty order list.
    #[serde(default, deserialize_with = "wire::optional_objects")]
    pub order: Option<Vec<OrderAttribution>>,
    /// Broker attribution when supplied.
    #[serde(default, deserialize_with = "wire::optional_objects")]
    pub broker: Option<Vec<BrokerAttribution>>,
}

/// A market participant's order attribution within a quote level.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderAttribution {
    /// Market participant identifier.
    pub mpid: MarketParticipantId,
    /// Attributed quantity.
    #[serde(deserialize_with = "wire::decimal")]
    pub size: Decimal,
}

/// Provider-supplied broker attribution within a quote level.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct BrokerAttribution {
    /// Broker ID, retaining provider spelling.
    pub bid: BrokerId,
    /// Broker name.
    pub name: String,
}

/// Footprint bars for a stock.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Footprints {
    /// Provider symbol.
    pub symbol: StockSymbol,
    /// Provider instrument ID.
    pub instrument_id: InstrumentId,
    /// Footprint records in provider response order.
    #[serde(deserialize_with = "wire::objects")]
    pub result: Vec<Footprint>,
}

/// Buy- and sell-initiated volume and price profiles for one footprint interval.
/// Totals are provider evidence and are never recomputed from detail maps.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Footprint {
    /// Offset-bearing interval timestamp.
    #[serde(deserialize_with = "wire::bar_timestamp")]
    pub time: Timestamp,
    /// Reported trading session.
    pub trading_session: TradingSession,
    /// Sum of buy and sell volumes.
    #[serde(deserialize_with = "wire::decimal")]
    pub total: Decimal,
    /// Buy-initiated minus sell-initiated volume.
    #[serde(deserialize_with = "wire::decimal")]
    pub delta: Decimal,
    /// Buy-initiated volume.
    #[serde(deserialize_with = "wire::decimal")]
    pub buy_total: Decimal,
    /// Sell-initiated volume.
    #[serde(deserialize_with = "wire::decimal")]
    pub sell_total: Decimal,
    /// Buy-initiated quantities at each price, keyed by exact decimal price.
    #[serde(deserialize_with = "wire::decimal_map")]
    pub buy_detail: BTreeMap<Decimal, Decimal>,
    /// Sell-initiated quantities at each price, keyed by exact decimal price.
    #[serde(deserialize_with = "wire::decimal_map")]
    pub sell_detail: BTreeMap<Decimal, Decimal>,
}

/// Response from the batch historical bars endpoint. A single-symbol query
/// uses this same envelope. Missing symbol rows are not fabricated.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct HistoryBarsBatch {
    /// Historical bars grouped by security, in provider response order.
    #[serde(deserialize_with = "wire::objects")]
    pub result: Vec<HistoricalBars>,
}

/// Historical bars for one security.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct HistoricalBars {
    /// Provider symbol.
    pub symbol: StockSymbol,
    /// Provider instrument ID.
    pub instrument_id: InstrumentId,
    /// Historical OHLCV records in provider response order.
    #[serde(deserialize_with = "wire::objects")]
    pub result: Vec<HistoricalBar>,
}

/// One historical OHLCV price record with reported session evidence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct HistoricalBar {
    /// Offset-bearing bar time.
    #[serde(deserialize_with = "wire::bar_timestamp")]
    pub time: Timestamp,
    /// Open price.
    #[serde(deserialize_with = "wire::decimal")]
    pub open: Decimal,
    /// Close price.
    #[serde(deserialize_with = "wire::decimal")]
    pub close: Decimal,
    /// High price.
    #[serde(deserialize_with = "wire::decimal")]
    pub high: Decimal,
    /// Low price.
    #[serde(deserialize_with = "wire::decimal")]
    pub low: Decimal,
    /// Provider volume.
    #[serde(deserialize_with = "wire::decimal")]
    pub volume: Decimal,
    /// Reported session evidence. AU and ZA require the field, while other
    /// regional references omit it. Aggregated bars may report an empty value.
    #[serde(
        default,
        alias = "trading_session",
        deserialize_with = "wire::historical_sessions"
    )]
    pub trading_sessions: HistoricalBarSessions,
}

/// Historical-bar session evidence, distinguishing an omitted regional
/// field from an explicitly empty provider value.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum HistoricalBarSessions {
    /// The provider response did not include a session field.
    #[default]
    Omitted,
    /// The provider explicitly reported an empty session string.
    Empty,
    /// The exact reported selection, in provider order.
    Reported(TradingSessions),
}

impl HistoricalBarSessions {
    /// Returns the actual session selection when present.
    #[must_use]
    pub const fn selection(&self) -> Option<&TradingSessions> {
        match self {
            Self::Reported(sessions) => Some(sessions),
            Self::Omitted | Self::Empty => None,
        }
    }
}
