// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Signed regional market data HTTP route bindings.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{Client, DecodeFailure, Error};

use super::{
    FootprintRequest, Footprints, HistoricalBarSessions, HistoricalBarsQuery,
    HistoricalBarsRequest, HistoryBarsBatch, QuoteRequest, Quotes, Snapshot, SnapshotRequest,
    StockCategory, StockDataContract, StockSymbol, TickRequest, Ticks, wire,
};

const VERSION: &str = "v3";
const TICKS: &str = "stock_ticks";
const SNAPSHOTS: &str = "stock_snapshots";
const QUOTES: &str = "stock_quotes";
const FOOTPRINTS: &str = "stock_footprints";
const BARS: &str = "stock_historical_bars";
const BATCH_BARS: &str = "stock_historical_bars_batch";

type Query = BTreeMap<String, Vec<String>>;

fn query_pair(query: &mut Query, key: &str, value: impl Into<String>) {
    query.insert(key.to_owned(), vec![value.into()]);
}

fn joined_symbols(symbols: &[StockSymbol]) -> String {
    symbols
        .iter()
        .map(StockSymbol::as_str)
        .collect::<Vec<_>>()
        .join(",")
}

fn verify_symbol(
    operation: &'static str,
    requested: &StockSymbol,
    response: &StockSymbol,
) -> Result<(), Error> {
    if requested != response {
        return Err(Error::Decode {
            operation,
            failure: DecodeFailure::InvalidField("symbol"),
        });
    }
    Ok(())
}

/// Verify response identities without requiring an entry for every requested
/// symbol: missing rows remain visible as absence rather than fabricated data.
/// Reject unsolicited or duplicate symbol rows to preserve response attribution.
fn verify_symbols<'a>(
    operation: &'static str,
    requested: &[StockSymbol],
    response: impl Iterator<Item = &'a StockSymbol>,
) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for symbol in response {
        if !requested.contains(symbol) || !seen.insert(symbol) {
            return Err(Error::Decode {
                operation,
                failure: DecodeFailure::InvalidField("symbol"),
            });
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct HistoricalBarsBody<'a> {
    symbols: &'a [StockSymbol],
    #[serde(flatten)]
    query: &'a HistoricalBarsQuery,
}

impl Client {
    /// Queries tick-by-tick transactions for one US stock or ETF.
    ///
    /// Preserves trade order, exact numeric precision, and the reported session
    /// and direction. The API requires an authenticated client, and delivery
    /// depends on Webull's market data permissions.
    ///
    /// # Errors
    ///
    /// Returns a typed authentication, rate-admission, transport, venue, or
    /// decode failure. A mismatched response symbol is invalid evidence.
    pub async fn stock_ticks(&self, request: &TickRequest) -> Result<Ticks, Error> {
        let contract = StockDataContract::for_region(self.endpoints().region());
        contract.validate_category(request.category)?;
        let mut query = Query::new();
        query_pair(&mut query, "symbol", request.symbol.as_str());
        query_pair(&mut query, "category", request.category.as_str());
        query_pair(&mut query, "count", request.count.to_string());
        query_pair(
            &mut query,
            "trading_sessions",
            request.trading_sessions.as_wire(),
        );
        self.market_data_get(
            TICKS,
            "/market-data/stocks/ticks/list",
            VERSION,
            &query,
            |operation, body| {
                let response: Ticks = wire::decode_object(operation, body)?;
                verify_symbol(operation, &request.symbol, &response.symbol)?;
                if contract.requires_tick_session()
                    && response
                        .result
                        .iter()
                        .any(|tick| tick.trading_session.is_none())
                {
                    return Err(Error::Decode {
                        operation,
                        failure: DecodeFailure::MissingField("trading_session"),
                    });
                }
                Ok(response)
            },
        )
        .await
    }

    /// Queries snapshots of up to 100 US stock or ETF symbols. Optional
    /// fields and any absent requested rows remain absent in the response.
    /// Returned rows retain the provider's order.
    ///
    /// # Errors
    ///
    /// Returns a typed authentication, rate-admission, transport, venue, or
    /// decode failure, including unsolicited or duplicate response symbol rows.
    pub async fn stock_snapshots(&self, request: &SnapshotRequest) -> Result<Vec<Snapshot>, Error> {
        StockDataContract::for_region(self.endpoints().region())
            .validate_category(request.category)?;
        let mut query = Query::new();
        query_pair(&mut query, "symbols", joined_symbols(&request.symbols));
        query_pair(&mut query, "category", request.category.as_str());
        query_pair(
            &mut query,
            "extend_hour_required",
            request.extend_hour_required.to_string(),
        );
        query_pair(
            &mut query,
            "overnight_required",
            request.overnight_required.to_string(),
        );
        self.market_data_get(
            SNAPSHOTS,
            "/market-data/stocks/snapshots/list",
            VERSION,
            &query,
            |operation, body| {
                let response: Vec<Snapshot> = wire::decode_objects(operation, body)?;
                verify_symbols(
                    operation,
                    &request.symbols,
                    response.iter().map(|row| &row.symbol),
                )?;
                Ok(response)
            },
        )
        .await
    }

    /// Queries a depth snapshot of one US stock or ETF. Bid and ask levels
    /// and attribution lists retain provider order.
    ///
    /// # Errors
    ///
    /// Returns a typed authentication, rate-admission, transport, venue, or
    /// decode failure. A mismatched response symbol is invalid evidence.
    pub async fn stock_quotes(&self, request: &QuoteRequest) -> Result<Quotes, Error> {
        let contract = StockDataContract::for_region(self.endpoints().region());
        contract.validate_category(request.category)?;
        let mut query = Query::new();
        query_pair(&mut query, "symbol", request.symbol.as_str());
        query_pair(&mut query, "category", request.category.as_str());
        query_pair(&mut query, "depth", request.depth.to_string());
        query_pair(
            &mut query,
            "overnight_required",
            request.overnight_required.to_string(),
        );
        self.market_data_get(
            QUOTES,
            "/market-data/stocks/depths/list",
            VERSION,
            &query,
            |operation, body| {
                let response: Quotes = wire::decode_object(operation, body)?;
                verify_symbol(operation, &request.symbol, &response.symbol)?;
                if contract.requires_quote_order()
                    && response
                        .asks
                        .iter()
                        .chain(&response.bids)
                        .any(|level| level.order.is_none())
                {
                    return Err(Error::Decode {
                        operation,
                        failure: DecodeFailure::MissingField("order"),
                    });
                }
                Ok(response)
            },
        )
        .await
    }

    /// Queries US stock footprint bars. Volume and price detail maps are
    /// decoded exactly; the provider's totals and interval order are preserved.
    /// The operation requires Webull's order-flow subscription.
    ///
    /// # Errors
    ///
    /// Returns a typed authentication, rate-admission, transport, venue, or
    /// decode failure, including unsolicited or duplicate symbol rows.
    pub async fn stock_footprints(
        &self,
        request: &FootprintRequest,
    ) -> Result<Vec<Footprints>, Error> {
        StockDataContract::for_region(self.endpoints().region())
            .validate_footprint_timespan(request.timespan)?;
        let mut query = Query::new();
        query_pair(&mut query, "symbols", joined_symbols(&request.symbols));
        query_pair(&mut query, "category", StockCategory::UsStock.as_str());
        query_pair(&mut query, "timespan", request.timespan.as_str());
        query_pair(
            &mut query,
            "real_time_required",
            request.real_time_required.to_string(),
        );
        if let Some(count) = request.count {
            query_pair(&mut query, "count", count.to_string());
        }
        if let Some(sessions) = &request.trading_sessions {
            query_pair(&mut query, "trading_sessions", sessions.as_wire());
        }
        self.market_data_get(
            FOOTPRINTS,
            "/market-data/stocks/footprints/list",
            VERSION,
            &query,
            |operation, body| {
                let response: Vec<Footprints> = wire::decode_objects(operation, body)?;
                verify_symbols(
                    operation,
                    &request.symbols,
                    response.iter().map(|row| &row.symbol),
                )?;
                Ok(response)
            },
        )
        .await
    }

    /// Queries historical bars for one US stock or ETF using the current batch
    /// route with a one-symbol list. The provider retired the old single-symbol
    /// GET route; the official SDK also delegates single-symbol queries to the
    /// batch route. A missing response row remains an empty batch result.
    /// As in [`Self::stock_historical_bars_batch`], bars retain their reported times.
    ///
    /// # Errors
    ///
    /// Returns a typed encoding, authentication, rate-admission, transport,
    /// venue, or decode failure.
    pub async fn stock_historical_bars(
        &self,
        symbol: &StockSymbol,
        query: &HistoricalBarsQuery,
    ) -> Result<HistoryBarsBatch, Error> {
        self.query_stock_bars(BARS, std::slice::from_ref(symbol), query)
            .await
    }

    /// Queries historical bars for up to 20 US stock or ETF symbols in one
    /// request. The documented body fields are serialized once for signing
    /// and transmission. Missing symbol rows are retained as missing.
    ///
    /// The client sends either or both bounds in every region and preserves
    /// the provider's response, including any adjacent bar outside the
    /// requested range.
    ///
    /// # Errors
    ///
    /// Returns a typed encoding, authentication, rate-admission, transport,
    /// venue, or decode failure.
    pub async fn stock_historical_bars_batch(
        &self,
        request: &HistoricalBarsRequest,
    ) -> Result<HistoryBarsBatch, Error> {
        self.query_stock_bars(BATCH_BARS, &request.symbols, &request.query)
            .await
    }

    async fn query_stock_bars(
        &self,
        operation: &'static str,
        symbols: &[StockSymbol],
        query: &HistoricalBarsQuery,
    ) -> Result<HistoryBarsBatch, Error> {
        let contract = StockDataContract::for_region(self.endpoints().region());
        contract.validate_bar_query(query)?;
        let body = crate::core::wire::encode(operation, &HistoricalBarsBody { symbols, query })?;
        self.market_data_post(
            operation,
            "/market-data/stocks/bars/list",
            VERSION,
            body,
            |operation, body| {
                let response: HistoryBarsBatch = wire::decode_object(operation, body)?;
                verify_symbols(
                    operation,
                    symbols,
                    response.result.iter().map(|row| &row.symbol),
                )?;
                if contract.requires_bar_sessions()
                    && response
                        .result
                        .iter()
                        .flat_map(|row| &row.result)
                        .any(|bar| bar.trading_sessions == HistoricalBarSessions::Omitted)
                {
                    return Err(Error::Decode {
                        operation,
                        failure: DecodeFailure::MissingField("trading_sessions"),
                    });
                }
                Ok(response)
            },
        )
        .await
    }
}
