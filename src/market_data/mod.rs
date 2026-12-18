// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull US stock and ETF market data across documented regions.
//!
//! Endpoint-specific requests are validated before sampling the admission
//! clock; responses retain documented financial precision and source order.

mod identity;
mod models;
mod region;
mod requests;
mod rest;
mod wire;

pub use identity::{
    BrokerId, InstrumentId, MarketDataRequestError, MarketParticipantId, StockCategory,
    StockSymbol, TradingSession, TradingSessions,
};
pub use models::{
    BrokerAttribution, Footprint, Footprints, HistoricalBar, HistoricalBarSessions, HistoricalBars,
    HistoryBarsBatch, OrderAttribution, QuoteLevel, Quotes, Snapshot, Tick, TickSide, Ticks,
};
pub(crate) use region::StockDataContract;
pub use requests::{
    BarAdjustment, BarTimespan, FootprintRequest, FootprintRequestBuilder, FootprintTimespan,
    HistoricalBarsQuery, HistoricalBarsQueryBuilder, HistoricalBarsRequest, QuoteRequest,
    SnapshotRequest, TickRequest,
};
