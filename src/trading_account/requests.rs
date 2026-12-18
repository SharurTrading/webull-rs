// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Validated instrument profile query filters.

use std::collections::BTreeSet;

use crate::market_data::StockSymbol;

use super::{
    AccountRequestError, InstrumentPaginationKey, InstrumentStatus, InstrumentSubCategory,
};

/// Instrument profile list request. The AU stock instrument route takes the
/// constant category `US_STOCK` for its stock and ETF directory.
///
/// See the [AU instrument reference](https://developer.webull.com.au/apis/docs/reference/instrument-list/).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StockInstrumentRequest {
    pub(super) symbols: Option<Vec<StockSymbol>>,
    pub(super) sub_category: Option<InstrumentSubCategory>,
    pub(super) status: Option<InstrumentStatus>,
    pub(super) pagination_key: Option<InstrumentPaginationKey>,
}

impl StockInstrumentRequest {
    /// Starts a request builder for stock instrument profiles. No optional
    /// filters are active until the caller supplies them.
    pub fn builder() -> StockInstrumentRequestBuilder {
        StockInstrumentRequestBuilder::default()
    }
}

/// Builds a stock instrument directory or explicit symbol query. Pagination
/// remains caller-driven; no page is fetched automatically.
#[derive(Clone, Debug, Default)]
#[must_use]
pub struct StockInstrumentRequestBuilder {
    symbols: Option<Vec<StockSymbol>>,
    sub_category: Option<InstrumentSubCategory>,
    status: Option<InstrumentStatus>,
    pagination_key: Option<InstrumentPaginationKey>,
}

impl StockInstrumentRequestBuilder {
    /// Selects one to 100 symbols. If omitted, the provider lists the directory.
    pub fn symbols(mut self, symbols: &[StockSymbol]) -> Self {
        self.symbols = Some(symbols.to_vec());
        self
    }

    /// Restricts the directory to one documented instrument sub-category.
    /// The provider only applies this filter when no symbol filter is present.
    pub fn sub_category(mut self, sub_category: InstrumentSubCategory) -> Self {
        self.sub_category = Some(sub_category);
        self
    }

    /// Selects a particular provider tradable status.
    pub fn status(mut self, status: InstrumentStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// Continues an earlier query using its unmodified continuation key.
    pub fn pagination_key(mut self, key: &InstrumentPaginationKey) -> Self {
        self.pagination_key = Some(key.clone());
        self
    }

    /// Validates and finalizes the request.
    ///
    /// # Errors
    ///
    /// Rejects empty, oversized, or duplicate symbol lists, and refuses the
    /// combination of explicit symbols with the ignored sub-category filter.
    pub fn build(self) -> Result<StockInstrumentRequest, AccountRequestError> {
        if let Some(symbols) = &self.symbols {
            if symbols.is_empty() || symbols.len() > 100 {
                return Err(AccountRequestError::SymbolCount);
            }
            if symbols.iter().collect::<BTreeSet<_>>().len() != symbols.len() {
                return Err(AccountRequestError::DuplicateSymbol);
            }
            if self.sub_category.is_some() {
                return Err(AccountRequestError::ConflictingInstrumentFilters);
            }
        }
        Ok(StockInstrumentRequest {
            symbols: self.symbols,
            sub_category: self.sub_category,
            status: self.status,
            pagination_key: self.pagination_key,
        })
    }
}
