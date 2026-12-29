// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Validated market data route requests.

use jiff::{SignedDuration, tz::Offset};
use serde::Serialize;

use super::{MarketDataRequestError, StockCategory, StockSymbol, TradingSession, TradingSessions};
use crate::Timestamp;

pub(super) fn validate_symbols(
    symbols: &[StockSymbol],
    max: usize,
) -> Result<(), MarketDataRequestError> {
    if symbols.is_empty() || symbols.len() > max {
        return Err(MarketDataRequestError::SymbolCount { max });
    }
    if symbols
        .iter()
        .enumerate()
        .any(|(index, symbol)| symbols[..index].contains(symbol))
    {
        return Err(MarketDataRequestError::DuplicateSymbol);
    }
    Ok(())
}

fn validate_count(count: u16, max: u16) -> Result<u16, MarketDataRequestError> {
    if count == 0 || count > max {
        return Err(MarketDataRequestError::Count { max });
    }
    Ok(count)
}

/// Request for one stock's recent tick-by-tick transactions.
/// See the [AU tick reference](https://developer.webull.com.au/apis/docs/reference/tick.md).
#[derive(Clone, Debug)]
pub struct TickRequest {
    pub(super) symbol: StockSymbol,
    pub(super) category: StockCategory,
    pub(super) count: u16,
    pub(super) trading_sessions: TradingSessions,
}

impl TickRequest {
    /// Creates a request using the documented default count of 30 ticks.
    #[must_use]
    pub fn new(
        symbol: StockSymbol,
        category: StockCategory,
        trading_sessions: TradingSessions,
    ) -> Self {
        Self {
            symbol,
            category,
            count: 30,
            trading_sessions,
        }
    }

    /// Requests between 1 and 1000 ticks inclusive.
    ///
    /// # Errors
    ///
    /// Refuses values outside the published range.
    pub fn with_count(mut self, count: u16) -> Result<Self, MarketDataRequestError> {
        self.count = validate_count(count, 1000)?;
        Ok(self)
    }

    /// Returns the security symbol being queried.
    #[must_use]
    pub fn symbol(&self) -> &StockSymbol {
        &self.symbol
    }
}

/// Batch snapshot request with up to 100 symbols.
/// See the [AU snapshot reference](https://developer.webull.com.au/apis/docs/reference/snapshot.md).
#[derive(Clone, Debug)]
pub struct SnapshotRequest {
    pub(super) symbols: Vec<StockSymbol>,
    pub(super) category: StockCategory,
    pub(super) extend_hour_required: bool,
    pub(super) overnight_required: bool,
}

impl SnapshotRequest {
    /// Validates a symbol list, with both optional session flags disabled.
    ///
    /// # Errors
    ///
    /// Refuses empty, duplicate or over-limit symbol lists.
    pub fn new(
        symbols: Vec<StockSymbol>,
        category: StockCategory,
    ) -> Result<Self, MarketDataRequestError> {
        validate_symbols(&symbols, 100)?;
        Ok(Self {
            symbols,
            category,
            extend_hour_required: false,
            overnight_required: false,
        })
    }

    /// Sets the inclusion of pre-market and after-hours data.
    #[must_use]
    pub fn with_extended_hours(mut self, required: bool) -> Self {
        self.extend_hour_required = required;
        self
    }

    /// Sets the inclusion of overnight trading data.
    #[must_use]
    pub fn with_overnight(mut self, required: bool) -> Self {
        self.overnight_required = required;
        self
    }

    /// Returns the requested symbols in caller order.
    #[must_use]
    pub fn symbols(&self) -> &[StockSymbol] {
        &self.symbols
    }
}

/// Request for a stock or ETF market-depth snapshot.
/// See the [AU quote reference](https://developer.webull.com.au/apis/docs/reference/quotes.md).
#[derive(Clone, Debug)]
pub struct QuoteRequest {
    pub(super) symbol: StockSymbol,
    pub(super) category: StockCategory,
    pub(super) depth: u8,
    pub(super) overnight_required: bool,
}

impl QuoteRequest {
    /// Creates a depth request, with overnight data disabled. Depth 1 requests
    /// top of book; the official SDK documents a US maximum of 50 levels.
    ///
    /// # Errors
    ///
    /// Refuses a depth outside 1–50.
    pub fn new(
        symbol: StockSymbol,
        category: StockCategory,
        depth: u8,
    ) -> Result<Self, MarketDataRequestError> {
        if depth == 0 || depth > 50 {
            return Err(MarketDataRequestError::Depth);
        }
        Ok(Self {
            symbol,
            category,
            depth,
            overnight_required: false,
        })
    }

    /// Sets the inclusion of overnight data.
    #[must_use]
    pub fn with_overnight(mut self, required: bool) -> Self {
        self.overnight_required = required;
        self
    }
}

/// Documented stock footprint granularities across the regional references.
/// JP's explicit interval enum differs from other reviewed regions, and the
/// client validates the applicable enum before sending a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FootprintTimespan {
    /// Five seconds (`S5`).
    S5,
    /// Fifteen seconds (`S15`).
    S15,
    /// One minute (`M1`).
    M1,
    /// Five minutes (`M5`).
    M5,
    /// Fifteen minutes (`M15`, JP).
    M15,
    /// Thirty minutes (`M30`).
    M30,
    /// Sixty minutes (`M60`, JP).
    M60,
    /// One hundred twenty minutes (`M120`, JP).
    M120,
    /// Two hundred forty minutes (`M240`, JP).
    M240,
    /// Daily (`D`, JP).
    D,
    /// Weekly (`W`, JP).
    W,
    /// Monthly (`M`, JP).
    M,
    /// Yearly (`Y`, JP).
    Y,
}

impl FootprintTimespan {
    /// Returns the exact Webull interval value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::S5 => "S5",
            Self::S15 => "S15",
            Self::M1 => "M1",
            Self::M5 => "M5",
            Self::M15 => "M15",
            Self::M30 => "M30",
            Self::M60 => "M60",
            Self::M120 => "M120",
            Self::M240 => "M240",
            Self::D => "D",
            Self::W => "W",
            Self::M => "M",
            Self::Y => "Y",
        }
    }
}

/// A US stock footprint request. The AU route lists only `US_STOCK`, even
/// though other market data requests support both stocks and ETFs.
/// See the [AU footprint reference](https://developer.webull.com.au/apis/docs/reference/footprint.md).
#[derive(Clone, Debug)]
pub struct FootprintRequest {
    pub(super) symbols: Vec<StockSymbol>,
    pub(super) timespan: FootprintTimespan,
    pub(super) count: Option<u16>,
    pub(super) real_time_required: bool,
    pub(super) trading_sessions: Option<TradingSessions>,
}

impl FootprintRequest {
    /// Starts a footprint request with provider defaults. The request is
    /// completed through the builder's checked `build` method.
    pub fn builder(
        symbols: Vec<StockSymbol>,
        timespan: FootprintTimespan,
    ) -> FootprintRequestBuilder {
        FootprintRequestBuilder(Self {
            symbols,
            timespan,
            count: None,
            real_time_required: false,
            trading_sessions: None,
        })
    }

    /// Returns the requested symbols.
    #[must_use]
    pub fn symbols(&self) -> &[StockSymbol] {
        &self.symbols
    }
}

/// Builder validating the published footprint request restrictions.
#[derive(Clone, Debug)]
#[must_use]
pub struct FootprintRequestBuilder(FootprintRequest);

impl FootprintRequestBuilder {
    /// Sets the optional record count. The provider defaults to 200; the
    /// supported explicit range is 1–1200.
    pub fn count(mut self, count: u16) -> Self {
        self.0.count = Some(count);
        self
    }

    /// Sends the specified `real_time_required` flag, whose documented effect
    /// is inclusion of unfinished minute bars when `true`.
    pub fn real_time_required(mut self, required: bool) -> Self {
        self.0.real_time_required = required;
        self
    }

    /// Sets the footprint trading-session filter. Overnight is not supported
    /// by the route, even though the generic schema enum lists `OVN`.
    pub fn trading_sessions(mut self, sessions: TradingSessions) -> Self {
        self.0.trading_sessions = Some(sessions);
        self
    }

    /// Completes and validates a footprint request before any request is sent.
    ///
    /// # Errors
    ///
    /// Empty, duplicate or over-limit symbol lists, out-of-range counts and
    /// overnight filters are rejected.
    pub fn build(self) -> Result<FootprintRequest, MarketDataRequestError> {
        let request = self.0;
        validate_symbols(&request.symbols, 20)?;
        if let Some(count) = request.count {
            validate_count(count, 1200)?;
        }
        if request
            .trading_sessions
            .as_ref()
            .is_some_and(|sessions| sessions.as_slice().contains(&TradingSession::Ovn))
        {
            return Err(MarketDataRequestError::FootprintOvernight);
        }
        Ok(request)
    }
}

/// Historical-bar granularities listed by the regional batch references.
/// The US reference excludes the second-based granularities.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum BarTimespan {
    /// Five seconds (`S5`).
    S5,
    /// Fifteen seconds (`S15`).
    S15,
    /// One minute (`M1`).
    M1,
    /// Five minutes (`M5`).
    M5,
    /// Fifteen minutes (`M15`).
    M15,
    /// Thirty minutes (`M30`).
    M30,
    /// Sixty minutes (`M60`).
    M60,
    /// One hundred twenty minutes (`M120`).
    M120,
    /// Two hundred forty minutes (`M240`).
    M240,
    /// Daily (`D`).
    D,
    /// Weekly (`W`).
    W,
    /// Monthly (`M`).
    M,
    /// Yearly (`Y`).
    Y,
}

/// Price adjustment filter documented for the US and HK historical-bars
/// routes. Other regions reject an explicitly selected adjustment.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum BarAdjustment {
    /// No adjustment (`NO_ADJ`).
    #[serde(rename = "NO_ADJ")]
    NoAdjustment,
    /// Forward adjustment (`PRE_ADJ`).
    #[serde(rename = "PRE_ADJ")]
    Forward,
    /// Backward adjustment (`AFTER_ADJ`).
    #[serde(rename = "AFTER_ADJ")]
    Backward,
}

/// Historical bar settings shared by single-symbol and batch queries.
/// See the [AU historical bars reference](https://developer.webull.com.au/apis/docs/reference/historical-bars.md).
#[derive(Clone, Debug, Serialize)]
pub struct HistoricalBarsQuery {
    pub(super) category: StockCategory,
    pub(super) timespan: BarTimespan,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    real_time_required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trading_sessions: Option<TradingSessions>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "super::wire::optional_timestamp_milliseconds"
    )]
    start_time: Option<Timestamp>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "super::wire::optional_timestamp_milliseconds"
    )]
    end_time: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) adjust_type: Option<BarAdjustment>,
}

impl HistoricalBarsQuery {
    /// Starts a historical bar settings builder for the required category and interval.
    pub fn builder(category: StockCategory, timespan: BarTimespan) -> HistoricalBarsQueryBuilder {
        HistoricalBarsQueryBuilder(Self {
            category,
            timespan,
            count: None,
            real_time_required: None,
            trading_sessions: None,
            start_time: None,
            end_time: None,
            adjust_type: None,
        })
    }
}

/// Validates optional historical bar settings without replacing provider defaults.
#[derive(Clone, Debug)]
#[must_use]
pub struct HistoricalBarsQueryBuilder(HistoricalBarsQuery);

impl HistoricalBarsQueryBuilder {
    /// Sets a record count (maximum 1200, or 1650 for `M1`). Omitting this
    /// setting retains the provider's default of 200.
    pub fn count(mut self, count: u16) -> Self {
        self.0.count = Some(count);
        self
    }

    /// Sets the literal boolean `real_time_required` wire flag. The AU
    /// reference says `true` pulls completed bars and `false` includes the
    /// latest data. The US description uses Y/N wording with reversed
    /// semantics but its JSON schema is boolean. Omission retains provider
    /// defaults in each deployment.
    pub fn real_time_required(mut self, required: bool) -> Self {
        self.0.real_time_required = Some(required);
        self
    }

    /// Sets the trading-session filter. The batch reference includes `OVN`.
    pub fn trading_sessions(mut self, sessions: TradingSessions) -> Self {
        self.0.trading_sessions = Some(sessions);
        self
    }

    /// Sets the optional start of the requested range in any region.
    ///
    /// The batch endpoint may return an adjacent earlier bar.
    /// The builder checks exact millisecond precision, range ordering, and
    /// the published maximum when both bounds are supplied.
    pub fn start_time(mut self, timestamp: Timestamp) -> Self {
        self.0.start_time = Some(timestamp);
        self
    }

    /// Sets the optional end of the requested range in any region.
    ///
    /// Provider delay permissions can affect the returned range.
    pub fn end_time(mut self, timestamp: Timestamp) -> Self {
        self.0.end_time = Some(timestamp);
        self
    }

    /// Sets the price adjustment filter, documented for US and HK.
    pub fn adjust_type(mut self, adjustment: BarAdjustment) -> Self {
        self.0.adjust_type = Some(adjustment);
        self
    }

    /// Completes checked historical bar settings.
    ///
    /// # Errors
    ///
    /// A count outside the interval's supported range, a sub-millisecond time
    /// bound, or an inverted time range is rejected. Paired time bounds may
    /// span at most 180 days for minute bars and five calendar years for
    /// daily bars. Daily limits use the UTC anniversary of the start time,
    /// with February 29 clamped to February 28 in a non-leap destination year.
    pub fn build(self) -> Result<HistoricalBarsQuery, MarketDataRequestError> {
        let query = self.0;
        let max = if query.timespan == BarTimespan::M1 {
            1650
        } else {
            1200
        };
        if let Some(count) = query.count {
            validate_count(count, max)?;
        }
        if query
            .start_time
            .into_iter()
            .chain(query.end_time)
            .any(|timestamp| timestamp.as_nanosecond() % 1_000_000 != 0)
        {
            return Err(MarketDataRequestError::TimePrecision);
        }
        if let (Some(start), Some(end)) = (query.start_time, query.end_time) {
            if start > end {
                return Err(MarketDataRequestError::TimeRange);
            }
            match query.timespan {
                BarTimespan::M1
                | BarTimespan::M5
                | BarTimespan::M15
                | BarTimespan::M30
                | BarTimespan::M60
                | BarTimespan::M120
                | BarTimespan::M240
                    if end.duration_since(start) > SignedDuration::from_hours(180 * 24) =>
                {
                    return Err(MarketDataRequestError::MinuteBarRange);
                }
                BarTimespan::D if exceeds_five_calendar_years(start, end) => {
                    return Err(MarketDataRequestError::DailyBarRange);
                }
                _ => {}
            }
        }
        Ok(query)
    }
}

/// Compare the UTC anniversary directly against the end date. This also
/// handles dates near the representable timestamp limit without constructing
/// an anniversary beyond the range of a timestamp.
fn exceeds_five_calendar_years(start: Timestamp, end: Timestamp) -> bool {
    let start = Offset::UTC.to_datetime(start);
    let end = Offset::UTC.to_datetime(end);
    let years = i32::from(end.year()) - i32::from(start.year());
    if years != 5 {
        return years > 5;
    }
    let anniversary_day = if start.month() == 2 && start.day() == 29 && !end.date().in_leap_year() {
        28
    } else {
        start.day()
    };
    (end.month(), end.day(), end.time()) > (start.month(), anniversary_day, start.time())
}

/// A batch request for up to 20 stock or ETF symbols using shared bar settings.
#[derive(Clone, Debug)]
pub struct HistoricalBarsRequest {
    pub(super) symbols: Vec<StockSymbol>,
    pub(super) query: HistoricalBarsQuery,
}

impl HistoricalBarsRequest {
    /// Validates the requested stock symbol list.
    ///
    /// # Errors
    ///
    /// Empty, duplicate, or greater-than-20 symbol lists are rejected.
    pub fn new(
        symbols: Vec<StockSymbol>,
        query: HistoricalBarsQuery,
    ) -> Result<Self, MarketDataRequestError> {
        validate_symbols(&symbols, 20)?;
        Ok(Self { symbols, query })
    }

    /// Returns the requested symbols.
    #[must_use]
    pub fn symbols(&self) -> &[StockSymbol] {
        &self.symbols
    }
}
