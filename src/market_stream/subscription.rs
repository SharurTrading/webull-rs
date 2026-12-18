// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

use std::collections::BTreeSet;

use serde::Serialize;
use thiserror::Error;
use zeroize::Zeroizing;

use crate::{
    Error,
    core::wire,
    market_data::{StockCategory, StockSymbol},
};

/// MQTT stock data streams documented in the regional references.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamDataType {
    /// Real-time order book.
    Quote,
    /// Market snapshot.
    Snapshot,
    /// Tick-by-tick transactions.
    Tick,
}

/// Invalid subscription parameters detected before making an HTTP request.
#[derive(Debug, Clone, Copy, Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum MarketSubscriptionError {
    /// A request must contain 1–100 distinct symbols.
    #[error("subscription requires 1–100 distinct symbols")]
    Symbols,
    /// A request must contain at least one distinct data type.
    #[error("subscription requires distinct data types")]
    Types,
    /// Book depth must be between 1 and 50.
    #[error("subscription depth must be between 1 and 50")]
    Depth,
    /// Overnight data is documented only for US stocks.
    #[error("overnight data is only documented for US stocks")]
    OvernightCategory,
}

/// Validated symbols and data types for a single subscribe/unsubscribe call.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct MarketSubscription {
    category: StockCategory,
    symbols: Vec<StockSymbol>,
    types: Vec<StreamDataType>,
}

impl MarketSubscription {
    /// Builds a single HTTP operation's subscription selection, preserving
    /// input symbol/type order. The category must be US stock or ETF.
    ///
    /// # Errors
    /// Rejects duplicate or empty lists, and lists of more than 100 symbols.
    pub fn new(
        category: StockCategory,
        symbols: Vec<StockSymbol>,
        types: Vec<StreamDataType>,
    ) -> Result<Self, MarketSubscriptionError> {
        if symbols.is_empty()
            || symbols.len() > 100
            || symbols.iter().collect::<BTreeSet<_>>().len() != symbols.len()
        {
            return Err(MarketSubscriptionError::Symbols);
        }
        if types.is_empty() || types.iter().collect::<BTreeSet<_>>().len() != types.len() {
            return Err(MarketSubscriptionError::Types);
        }
        Ok(Self {
            category,
            symbols,
            types,
        })
    }

    /// Stock or ETF category.
    #[must_use]
    pub const fn category(&self) -> StockCategory {
        self.category
    }

    /// Symbols in input order.
    #[must_use]
    pub fn symbols(&self) -> &[StockSymbol] {
        &self.symbols
    }

    /// Data types in input order.
    #[must_use]
    pub fn data_types(&self) -> &[StreamDataType] {
        &self.types
    }
}

/// A subscribe request, including the documented snapshot-grab and depth flags.
#[derive(Debug, Clone, Eq, PartialEq)]
#[must_use]
pub struct MarketSubscribe {
    selection: MarketSubscription,
    grab: bool,
    depth: Option<u8>,
    overnight: Option<bool>,
}

impl MarketSubscribe {
    /// Creates a subscription with explicit snapshot-fetch behavior. The
    /// default book depth (ten) and overnight preference are left to Webull.
    pub const fn new(selection: MarketSubscription, grab_snapshot: bool) -> Self {
        Self {
            selection,
            grab: grab_snapshot,
            depth: None,
            overnight: None,
        }
    }

    pub(super) const fn category(&self) -> StockCategory {
        self.selection.category
    }

    /// Explicitly sets requested order-book depth.
    ///
    /// # Errors
    /// Returns a typed validation error for values outside 1–50.
    pub fn with_depth(mut self, depth: u8) -> Result<Self, MarketSubscriptionError> {
        if !(1..=50).contains(&depth) {
            return Err(MarketSubscriptionError::Depth);
        }
        self.depth = Some(depth);
        Ok(self)
    }

    /// Includes or excludes the overnight session explicitly.
    ///
    /// # Errors
    /// Returns an error if overnight data is requested for an ETF category.
    pub fn with_overnight(mut self, enabled: bool) -> Result<Self, MarketSubscriptionError> {
        if enabled && self.selection.category != StockCategory::UsStock {
            return Err(MarketSubscriptionError::OvernightCategory);
        }
        self.overnight = Some(enabled);
        Ok(self)
    }

    pub(super) fn encode(&self, session: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            session_id: &'a str,
            symbols: &'a [StockSymbol],
            category: StockCategory,
            sub_types: &'a [StreamDataType],
            grab: &'static str,
            #[serde(skip_serializing_if = "Option::is_none")]
            depth: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            overnight_required: Option<bool>,
        }
        let body = Wire {
            session_id: session,
            symbols: &self.selection.symbols,
            category: self.selection.category,
            sub_types: &self.selection.types,
            grab: if self.grab { "true" } else { "false" },
            depth: self.depth.map(|value| value.to_string()),
            overnight_required: self.overnight,
        };
        wire::encode("market_stream_subscribe", &body)
    }
}

pub(super) fn encode_unsubscribe(
    session: &str,
    selection: Option<&MarketSubscription>,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    #[derive(Serialize)]
    struct Wire<'a> {
        session_id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        symbols: Option<&'a [StockSymbol]>,
        #[serde(skip_serializing_if = "Option::is_none")]
        category: Option<StockCategory>,
        #[serde(skip_serializing_if = "Option::is_none")]
        sub_types: Option<&'a [StreamDataType]>,
        unsubscribe_all: bool,
    }
    // Official SDK accepts absent symbol/category/type for unsubscribe_all.
    let body = Wire {
        session_id: session,
        symbols: selection.map(|s| s.symbols.as_slice()),
        category: selection.map(|s| s.category),
        sub_types: selection.map(|s| s.types.as_slice()),
        unsubscribe_all: selection.is_none(),
    };
    wire::encode(
        if selection.is_some() {
            "market_stream_unsubscribe"
        } else {
            "market_stream_unsubscribe_all"
        },
        &body,
    )
}
