// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull AU stock-instrument and read-only account API bindings.
//!
//! Identities and cursor values retain their exact provider representation.
//! Financial values decode from exact decimal strings, and requests preserve
//! the documented filter and response attribution semantics.

mod identity;
mod models;
mod requests;
mod rest;

pub use identity::{
    AccountId, AccountNumber, AccountRequestError, CurrencyCode, InstrumentPaginationKey,
    PositionId, UserId,
};
pub use models::{
    Account, AccountBalance, AccountBalanceDetails, AccountClass, AccountCurrencyAssets,
    AccountPosition, AccountPositions, AccountType, InstrumentStatus, InstrumentSubCategory,
    PositionInstrumentType, StockInstrument, StockInstrumentPage,
};
pub use requests::{StockInstrumentRequest, StockInstrumentRequestBuilder};
