// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! AU trading instrument, account, balance, and position response models.

use serde::Deserialize;

use crate::{
    Decimal,
    core::wire,
    market_data::{InstrumentId, StockCategory, StockSymbol},
};

use super::{AccountId, AccountNumber, CurrencyCode, InstrumentPaginationKey, PositionId, UserId};

/// Provider tradable-status values published for stock instrument queries.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub enum InstrumentStatus {
    /// The provider labels the instrument tradable (`OC`).
    #[serde(rename = "OC")]
    Tradable,
    /// Only liquidation is allowed (`CO`).
    #[serde(rename = "CO")]
    LiquidateOnly,
    /// The provider labels the instrument non-tradable (`NT`).
    #[serde(rename = "NT")]
    NonTradable,
}

impl InstrumentStatus {
    /// Returns the exact documented provider filter value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tradable => "OC",
            Self::LiquidateOnly => "CO",
            Self::NonTradable => "NT",
        }
    }
}

/// AU stock instrument directory sub-category. These are profile metadata;
/// a directory classification does not establish permission to place orders.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub enum InstrumentSubCategory {
    /// Common stock (`COMMON_STOCK`).
    #[serde(rename = "COMMON_STOCK")]
    CommonStock,
    /// Exchange-traded fund (`ETF`).
    #[serde(rename = "ETF")]
    Etf,
    /// Preferred stock profile (`PREFERRED_STOCK`).
    #[serde(rename = "PREFERRED_STOCK")]
    PreferredStock,
    /// Warrant profile (`WARRANT`).
    #[serde(rename = "WARRANT")]
    Warrant,
    /// Units profile (`UNITS`).
    #[serde(rename = "UNITS")]
    Units,
    /// Rights profile (`RIGHT`).
    #[serde(rename = "RIGHT")]
    Right,
}

impl InstrumentSubCategory {
    /// Returns the exact documented provider filter spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommonStock => "COMMON_STOCK",
            Self::Etf => "ETF",
            Self::PreferredStock => "PREFERRED_STOCK",
            Self::Warrant => "WARRANT",
            Self::Units => "UNITS",
            Self::Right => "RIGHT",
        }
    }
}

/// One stock instrument profile. Identity and category evidence is required.
/// Other fields that the reference schema does not require remain optional.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct StockInstrument {
    /// Provider security name, when present.
    pub name: Option<String>,
    /// Unique Webull instrument identity.
    pub instrument_id: InstrumentId,
    /// Provider exchange code, when present.
    pub exchange_code: Option<String>,
    /// Asset category of the returned profile.
    pub category: StockCategory,
    /// Provider symbol.
    pub symbol: StockSymbol,
    /// Tradable status, when supplied.
    pub status: Option<InstrumentStatus>,
    /// Whether the provider reports the instrument can be shorted.
    pub shortable: Option<bool>,
    /// Whether the provider reports fractional support.
    pub fractionable: Option<bool>,
    /// Whether the provider reports margin eligibility.
    pub marginable: Option<bool>,
    /// Whether the provider reports overnight trading support.
    pub overnight_trading_supported: Option<bool>,
    /// Initial margin requirement ratio for long positions.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub margin_requirement_long: Option<Decimal>,
    /// Initial margin requirement ratio for short positions.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub margin_requirement_short: Option<Decimal>,
    /// Intraday margin ratio for long positions.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub intraday_margin_long: Option<Decimal>,
    /// Intraday margin ratio for short positions.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub intraday_margin_short: Option<Decimal>,
    /// Maintenance margin ratio for long positions.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub maintenance_margin_long: Option<Decimal>,
    /// Maintenance margin ratio for short positions.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub maintenance_margin_short: Option<Decimal>,
    /// Whether the provider reports the instrument as easy to borrow.
    pub easy_to_borrow: Option<bool>,
    /// Quantity of one lot, when supplied.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub lot_size: Option<Decimal>,
    /// Denomination of the instrument, when supplied.
    pub currency: Option<CurrencyCode>,
    /// Provider stock instrument sub-category.
    pub sub_category: Option<InstrumentSubCategory>,
}

/// One provider page of instrument profiles, in provider response order.
/// An absent pagination key is documented evidence of the last page.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct StockInstrumentPage {
    /// Returned instrument profiles. Missing symbol rows remain absent.
    #[serde(deserialize_with = "wire::objects")]
    pub data: Vec<StockInstrument>,
    /// Exact next-page continuation key, if provided.
    pub pagination_key: Option<InstrumentPaginationKey>,
}

/// Account type reported by the AU account list reference.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub enum AccountType {
    /// Cash account.
    #[serde(rename = "CASH")]
    Cash,
    /// Margin account.
    #[serde(rename = "MARGIN")]
    Margin,
}

/// Account classification returned by the AU account list reference.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub enum AccountClass {
    /// Individual cash account (`INDIVIDUAL_CASH`).
    #[serde(rename = "INDIVIDUAL_CASH")]
    IndividualCash,
    /// Individual US margin account (`INDIVIDUAL_US_MARGIN`).
    #[serde(rename = "INDIVIDUAL_US_MARGIN")]
    IndividualUsMargin,
}

/// One account visible to the caller's authenticated application.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Account {
    /// Provider user identifier, when supplied.
    pub user_id: Option<UserId>,
    /// Required account identifier used for subsequent account calls.
    pub account_id: AccountId,
    /// Brokerage account number, when supplied.
    pub account_number: Option<AccountNumber>,
    /// Provider account type, when supplied.
    pub account_type: Option<AccountType>,
    /// Provider classification, when supplied.
    pub account_class: Option<AccountClass>,
}

/// Balance evidence scoped to the requested account. The provider body does not
/// echo the account ID, so this identifier is the validated request identity.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct AccountBalance {
    /// Account identifier from the request.
    pub account_id: AccountId,
    /// The provider's aggregate and per-currency balance evidence.
    pub balance: AccountBalanceDetails,
}

/// Required balance fields published by the AU account-balance reference.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct AccountBalanceDetails {
    /// Denomination of the account aggregate values.
    pub total_asset_currency: CurrencyCode,
    /// Aggregate cash balance in the reported denomination.
    #[serde(deserialize_with = "wire::decimal")]
    pub total_cash_balance: Decimal,
    /// Aggregate holding market value.
    #[serde(deserialize_with = "wire::decimal")]
    pub total_market_value: Decimal,
    /// Aggregate unrealized profit or loss.
    #[serde(deserialize_with = "wire::decimal")]
    pub total_unrealized_profit_loss: Decimal,
    /// Per-currency balance details, in provider response order.
    #[serde(deserialize_with = "wire::objects")]
    pub account_currency_assets: Vec<AccountCurrencyAssets>,
}

/// Detailed account assets denominated in one reported currency.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct AccountCurrencyAssets {
    /// Denomination of all amounts in this row.
    pub currency: CurrencyCode,
    /// Cash balance.
    #[serde(deserialize_with = "wire::decimal")]
    pub cash_balance: Decimal,
    /// Holding market value.
    #[serde(deserialize_with = "wire::decimal")]
    pub market_value: Decimal,
    /// Provider buying power.
    #[serde(deserialize_with = "wire::decimal")]
    pub buying_power: Decimal,
    /// Unrealized profit or loss.
    #[serde(deserialize_with = "wire::decimal")]
    pub unrealized_profit_loss: Decimal,
}

/// Instrument type published for account positions in the AU reference.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub enum PositionInstrumentType {
    /// US equity instrument (`EQUITY`).
    #[serde(rename = "EQUITY")]
    Equity,
}

/// Position evidence scoped to the requested account; the venue response array
/// does not repeat the account identifier on each row.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct AccountPositions {
    /// Validated account identifier from the request.
    pub account_id: AccountId,
    /// Returned positions in provider response order.
    pub positions: Vec<AccountPosition>,
}

/// Position fields required by the AU account positions reference.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct AccountPosition {
    /// Provider position identity.
    pub position_id: PositionId,
    /// Currency of price and profit-or-loss evidence.
    pub currency: CurrencyCode,
    /// Reported position quantity with no implicit side or rounding.
    #[serde(deserialize_with = "wire::decimal")]
    pub quantity: Decimal,
    /// Provider symbol.
    pub symbol: StockSymbol,
    /// Provider instrument type.
    pub instrument_type: PositionInstrumentType,
    /// Last reported price.
    #[serde(deserialize_with = "wire::decimal")]
    pub last_price: Decimal,
    /// Reported position cost price.
    #[serde(deserialize_with = "wire::decimal")]
    pub cost_price: Decimal,
    /// Reported unrealized profit or loss.
    #[serde(deserialize_with = "wire::decimal")]
    pub unrealized_profit_loss: Decimal,
}
