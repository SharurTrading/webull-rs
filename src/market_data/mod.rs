// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull AU US stock and ETF market data.
//!
//! Endpoint-specific requests are validated before sampling the admission
//! clock; responses retain documented financial precision and source order.

mod identity;
mod models;
mod requests;
mod rest;
mod wire;

pub use identity::{
    BrokerId, InstrumentId, MarketDataRequestError, MarketParticipantId, StockCategory,
    StockSymbol, TradingSession, TradingSessions,
};
pub use models::{
    BrokerAttribution, Footprint, Footprints, HistoricalBar, HistoricalBars, HistoryBarsBatch,
    OrderAttribution, QuoteLevel, Quotes, Snapshot, Tick, TickSide, Ticks,
};
pub use requests::{
    BarTimespan, FootprintRequest, FootprintRequestBuilder, FootprintTimespan, HistoricalBarsQuery,
    HistoricalBarsQueryBuilder, HistoricalBarsRequest, QuoteRequest, SnapshotRequest, TickRequest,
};
