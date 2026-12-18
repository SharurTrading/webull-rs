// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

use crate::{
    Decimal, Timestamp, VenueMessage,
    market_data::{BrokerId, InstrumentId, MarketParticipantId, StockSymbol},
};

/// Provider identity and observation timestamp common to streaming records.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct StreamBasic {
    /// Security symbol as returned by Webull.
    pub symbol: StockSymbol,
    /// Provider instrument identifier.
    pub instrument_id: InstrumentId,
    /// Millisecond Unix timestamp decoded exactly, according to the SDK.
    pub timestamp: Timestamp,
    /// Optional trading-session string from the official SDK's extended Basic
    /// definition. Unknown strings are preserved rather than mapped to a session.
    pub trading_session: Option<String>,
}

/// Individual order within a market data price level.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct BookOrder {
    /// Market participant identifier, when supplied.
    pub mpid: Option<MarketParticipantId>,
    /// Order quantity, when supplied.
    pub size: Option<Decimal>,
}

/// Broker information associated with a market data price level. The
/// provider identifies `bid` as a broker ID in the
/// [AU quotes reference](https://developer.webull.com.au/apis/docs/reference/quotes/).
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct BookBroker {
    /// Broker identifier in the provider's `bid` field, when supplied.
    pub bid: Option<BrokerId>,
    /// Broker name, when supplied.
    pub name: Option<String>,
}

/// One price level in the provider's book record.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct BookLevel {
    /// Price, when supplied.
    pub price: Option<Decimal>,
    /// Quantity, when supplied.
    pub size: Option<Decimal>,
    /// Individual orders in provider order.
    pub orders: Vec<BookOrder>,
    /// Broker records in provider order.
    pub brokers: Vec<BookBroker>,
}

/// Real-time order-book record (`quote`). The provider does not document a
/// sequence number or full/delta bit on this topic; consumers must preserve
/// its reported semantics without fabricating one.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct StreamQuote {
    /// Provider identity and observation timestamp.
    pub basic: StreamBasic,
    /// Ask levels, in source order.
    pub asks: Vec<BookLevel>,
    /// Bid levels, in source order.
    pub bids: Vec<BookLevel>,
}

/// Provider market snapshot (`snapshot`). Omitted/empty protobuf scalars are
/// absent values, consistent with the SDK. Present quantities and numeric
/// strings must decode exactly.
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct StreamSnapshot {
    /// Provider identity and observation timestamp.
    pub basic: StreamBasic,
    /// Last regular-session trade timestamp.
    pub trade_time: Option<Timestamp>,
    /// Last regular-session price.
    pub price: Option<Decimal>,
    /// Opening price.
    pub open: Option<Decimal>,
    /// Highest price.
    pub high: Option<Decimal>,
    /// Lowest price.
    pub low: Option<Decimal>,
    /// Prior closing price.
    pub pre_close: Option<Decimal>,
    /// Cumulative volume.
    pub volume: Option<Decimal>,
    /// Price change.
    pub change: Option<Decimal>,
    /// Change ratio in the provider's units.
    pub change_ratio: Option<Decimal>,
    /// Extended-hours trade timestamp.
    pub ext_trade_time: Option<Timestamp>,
    /// Extended-hours price.
    pub ext_price: Option<Decimal>,
    /// Extended-hours high price.
    pub ext_high: Option<Decimal>,
    /// Extended-hours low price.
    pub ext_low: Option<Decimal>,
    /// Extended-hours volume.
    pub ext_volume: Option<Decimal>,
    /// Extended-hours price change.
    pub ext_change: Option<Decimal>,
    /// Extended-hours change ratio in provider units.
    pub ext_change_ratio: Option<Decimal>,
    /// Overnight trade timestamp.
    pub ovn_trade_time: Option<Timestamp>,
    /// Overnight price.
    pub ovn_price: Option<Decimal>,
    /// Overnight high price.
    pub ovn_high: Option<Decimal>,
    /// Overnight low price.
    pub ovn_low: Option<Decimal>,
    /// Overnight volume.
    pub ovn_volume: Option<Decimal>,
    /// Overnight price change.
    pub ovn_change: Option<Decimal>,
    /// Overnight change ratio in provider units.
    pub ovn_change_ratio: Option<Decimal>,
}

/// Individual tick transaction record (`tick`).
#[derive(Debug, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub struct StreamTick {
    /// Provider identity and observation timestamp.
    pub basic: StreamBasic,
    /// Provider trade-time string, preserved as the streaming reference
    /// does not specify a format for this field.
    pub time: Option<String>,
    /// Trade price, when supplied.
    pub price: Option<Decimal>,
    /// Trade volume, when supplied.
    pub volume: Option<Decimal>,
    /// Provider trade-side string, when supplied.
    pub side: Option<String>,
}

/// Server JSON notification (`notice`).
#[derive(Debug)]
#[non_exhaustive]
pub enum MarketStreamNotice {
    /// Provider delivery diagnostics. A nonzero `dropped` count is explicit
    /// provider evidence of dropped data, distinct from consumer lag.
    Status {
        /// Provider round-trip time in its reported units.
        rtt: u64,
        /// Number of dropped messages reported by the provider.
        dropped: u64,
        /// Number of sent messages reported by the provider.
        sent: u64,
    },
    /// Future or permission-related notice. The untrusted provider text is
    /// retained in redacted storage for explicit caller inspection.
    Other {
        /// Provider notification type, redacted by default.
        kind: VenueMessage,
        /// Notification content when supplied, redacted by default.
        content: Option<VenueMessage>,
    },
}

/// Typed inbound streaming event, retaining the original topic semantics.
#[derive(Debug)]
#[non_exhaustive]
pub enum MarketStreamEvent {
    /// Real-time order-book record.
    Quote(StreamQuote),
    /// Market snapshot record.
    Snapshot(Box<StreamSnapshot>),
    /// Tick-by-tick transaction record.
    Tick(StreamTick),
    /// Notification from the server.
    Notice(MarketStreamNotice),
    /// Server heartbeat/online check. The payload must be empty.
    Echo,
}
