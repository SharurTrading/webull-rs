// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Regional US stock instrument and read-only account response models.

use serde::{Deserialize, Serialize};

use crate::{
    Decimal,
    core::wire,
    market_data::{InstrumentId, StockCategory, StockSymbol},
};

use super::{
    AccountId, AccountNumber, CurrencyCode, InstrumentPaginationKey, PositionId, PositionItemId,
    PositionLegId, PositionSymbol, UserId,
};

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

/// US stock instrument directory sub-category. These are profile metadata;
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
    /// US directory ETF leverage flag, as reported by the provider.
    pub etf_leveraged_flag: Option<String>,
    /// US directory ETF leverage factor.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub etf_leveraged_factor: Option<Decimal>,
    /// Whether the provider identifies a listed ETF as tracking crypto assets.
    pub crypto_etf: Option<bool>,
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

/// Exact account type reported by the regional account list.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub enum AccountType {
    /// Cash account.
    #[serde(rename = "CASH")]
    Cash,
    /// Margin account.
    #[serde(rename = "MARGIN")]
    Margin,
    /// The `MRGN` spelling reported by AU, SG and HK test accounts.
    #[serde(rename = "MRGN")]
    Mrgn,
    /// Japanese, UK or EU US margin account (`US_MARGIN`).
    #[serde(rename = "US_MARGIN")]
    UsMargin,
    /// Japanese US option account classification; read-only evidence.
    #[serde(rename = "US_OPTION")]
    UsOption,
}

/// Regional account classification, including accounts outside equity trading scope.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub enum AccountClass {
    /// Individual cash account (`INDIVIDUAL_CASH`).
    #[serde(rename = "INDIVIDUAL_CASH")]
    IndividualCash,
    /// Individual US margin account (`INDIVIDUAL_US_MARGIN`).
    #[serde(rename = "INDIVIDUAL_US_MARGIN")]
    IndividualUsMargin,
    /// US individual margin account.
    #[serde(rename = "INDIVIDUAL_MARGIN")]
    IndividualMargin,
    /// Individual margin class reported in Hong Kong, Singapore and AU test accounts.
    #[serde(rename = "INDIVIDUAL_MRGN")]
    IndividualMrgn,
    /// Japanese/EU individual US option account.
    #[serde(rename = "INDIVIDUAL_US_OPTION")]
    IndividualUsOption,
    /// US Roth IRA.
    #[serde(rename = "ROTH_IRA")]
    RothIra,
    /// US traditional IRA.
    #[serde(rename = "TRADITIONAL_IRA")]
    TraditionalIra,
    /// US rollover IRA.
    #[serde(rename = "ROLLOVER_IRA")]
    RolloverIra,
    /// US managed Roth IRA.
    #[serde(rename = "MANAGED_ROTH_IRA")]
    ManagedRothIra,
    /// US managed traditional IRA.
    #[serde(rename = "MANAGED_TRADITIONAL_IRA")]
    ManagedTraditionalIra,
    /// US crypto account; read-only account evidence.
    #[serde(rename = "CRYPTO")]
    Crypto,
    /// US futures account; read-only account evidence.
    #[serde(rename = "FUTURES")]
    Futures,
    /// US event-contract cash account; read-only account evidence.
    #[serde(rename = "EVENTS_CASH")]
    EventsCash,
    /// Hong Kong futures margin account; read-only account evidence.
    #[serde(rename = "FUTURES_MRGN")]
    FuturesMrgn,
    /// Hong Kong institutional cash account.
    #[serde(rename = "INSTITUTIONAL_CASH")]
    InstitutionalCash,
    /// Hong Kong institutional margin account.
    #[serde(rename = "INSTITUTIONAL_MRGN")]
    InstitutionalMrgn,
    /// Hong Kong institutional futures margin account.
    #[serde(rename = "INSTITUTIONAL_FUTURES_MRGN")]
    InstitutionalFuturesMrgn,
    /// UK stocks and shares ISA cash account.
    #[serde(rename = "STOCK_ISA_CASH")]
    StockIsaCash,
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
    /// Provider account label, in regions whose reference includes it.
    pub account_label: Option<String>,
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

/// Common aggregate balance fields and additional documented regional evidence.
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
    /// Total net account value. Hong Kong test accounts may omit it.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub total_net_liquidation_value: Option<Decimal>,
    /// Total daily profit or loss, when reported.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub total_day_profit_loss: Option<Decimal>,
    /// Maintenance margin requirement.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub maintenance_margin: Option<Decimal>,
    /// Used margin.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub used_margin: Option<Decimal>,
    /// Margin reserved for open orders.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub used_margin_for_open_order: Option<Decimal>,
    /// Initial margin requirement.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub init_margin: Option<Decimal>,
    /// Intraday margin requirement.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub intraday_margin: Option<Decimal>,
    /// Margin excess.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub margin_excess: Option<Decimal>,
    /// Provider-reported margin ratio, without rescaling.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub margin_ratio: Option<Decimal>,
    /// Japan one-day margin used.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub one_day_used_margin: Option<Decimal>,
    /// Japan one-day margin reserved for open orders.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub one_day_used_margin_for_open_order: Option<Decimal>,
    /// Malaysia equity account cash.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub total_equity_cash_balance: Option<Decimal>,
    /// Malaysia option account cash (read-only account evidence).
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub total_option_cash_balance: Option<Decimal>,
    /// US day trades remaining, as a provider text count or `UNLIMITED`.
    pub day_trades_left: Option<String>,
    /// Open margin calls, preserving the US scalar or HK array wire shape.
    pub open_margin_calls: Option<OpenMarginCalls>,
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
    /// General buying power, optional in the US and on Brazil's test deployment.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub buying_power: Option<Decimal>,
    /// Unrealized profit or loss.
    #[serde(deserialize_with = "wire::decimal")]
    pub unrealized_profit_loss: Decimal,
    /// Settled cash.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub settled_cash: Option<Decimal>,
    /// Unsettled cash.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub unsettled_cash: Option<Decimal>,
    /// In-transit funds.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub held_amount: Option<Decimal>,
    /// Frozen funds.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub frozen_amount: Option<Decimal>,
    /// Unpaid interest.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub interests_unpaid: Option<Decimal>,
    /// Net liquidation value.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub net_liquidation_value: Option<Decimal>,
    /// Option buying power (read-only account evidence).
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub option_buying_power: Option<Decimal>,
    /// Day-trade buying power.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub day_buying_power: Option<Decimal>,
    /// Overnight buying power.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub overnight_buying_power: Option<Decimal>,
    /// Night-trading buying power.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub night_trading_buying_power: Option<Decimal>,
    /// Daily profit or loss.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub day_profit_loss: Option<Decimal>,
    /// Used margin.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub used_margin: Option<Decimal>,
    /// Margin reserved for open orders.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub used_margin_for_open_order: Option<Decimal>,
    /// Initial margin.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub init_margin: Option<Decimal>,
    /// Maintenance margin.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub maintenance_margin: Option<Decimal>,
    /// Intraday margin.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub intraday_margin: Option<Decimal>,
    /// Margin excess.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub margin_excess: Option<Decimal>,
    /// Provider-reported margin ratio, without rescaling.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub margin_ratio: Option<Decimal>,
    /// Japan one-day margin buying power.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub one_day_buying_power: Option<Decimal>,
    /// Malaysia stock buying power.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub equity_buying_power: Option<Decimal>,
    /// Withdrawable balance (read-only evidence); regional examples include exact scientific notation.
    #[serde(default, deserialize_with = "wire::optional_scientific_decimal")]
    pub available_withdrawal: Option<Decimal>,
}

/// Documented provider margin-call code.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MarginCall {
    /// Provider margin-call code (`EM`).
    Em,
    /// Provider margin-call code (`RM`).
    Rm,
    /// Provider margin-call code (`RT`).
    Rt,
    /// Provider margin-call code (`DT`).
    Dt,
}

/// Variation in the provider margin-call wire shape.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
#[serde(untagged)]
pub enum OpenMarginCalls {
    /// Scalar in the US account balance schema.
    Scalar(MarginCall),
    /// Array in the Hong Kong account balance schema.
    List(Vec<MarginCall>),
}

/// Provider position instrument type, including read-only out-of-scope holdings.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub enum PositionInstrumentType {
    /// Equity instrument (`EQUITY`); this code does not identify the market.
    #[serde(rename = "EQUITY")]
    Equity,
    /// Bond holding. No trading capability is implied.
    #[serde(rename = "BOND")]
    Bond,
    /// Option holding; no option trading capability implied.
    #[serde(rename = "OPTION")]
    Option,
    /// Futures holding; no futures trading capability implied.
    #[serde(rename = "FUTURES")]
    Futures,
    /// Crypto holding; no crypto trading capability implied.
    #[serde(rename = "CRYPTO")]
    Crypto,
    /// Event-contract holding; no event-contract trading capability implied.
    #[serde(rename = "EVENT")]
    Event,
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

/// Provider position evidence, including additional regional fields.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct AccountPosition {
    /// Provider position identity. Japan may identify a holding without this field.
    pub position_id: Option<PositionId>,
    /// Currency of price and profit-or-loss evidence.
    pub currency: CurrencyCode,
    /// Reported position quantity with no implicit side or rounding.
    #[serde(deserialize_with = "wire::decimal")]
    pub quantity: Decimal,
    /// Exact response symbol, including internal spaces on bonds.
    pub symbol: PositionSymbol,
    /// Provider instrument type.
    pub instrument_type: PositionInstrumentType,
    /// Last reported price.
    #[serde(deserialize_with = "wire::decimal")]
    pub last_price: Decimal,
    /// Reported position cost price.
    #[serde(deserialize_with = "wire::decimal")]
    pub cost_price: Decimal,
    /// Cost price with fees, when reported. The provider does not itemize fees here.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub cost_price_with_fees: Option<Decimal>,
    /// Total cost as reported, without deriving a lot basis or matching method.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub total_cost: Option<Decimal>,
    /// Reported unrealized profit or loss.
    #[serde(deserialize_with = "wire::decimal")]
    pub unrealized_profit_loss: Decimal,
    /// Available quantity when reported, including scientific decimal text in Japan.
    #[serde(default, deserialize_with = "wire::optional_scientific_decimal")]
    pub available_quantity: Option<Decimal>,
    /// Market value in the original traded currency.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub market_value: Option<Decimal>,
    /// Full security name when supplied.
    pub symbol_name: Option<String>,
    /// Provider exchange identity when supplied.
    pub exchange_code: Option<String>,
    /// Provider instrument identifier.
    pub instrument_id: Option<InstrumentId>,
    /// Japan account tax classification.
    pub account_tax_type: Option<AccountTaxType>,
    /// Base currency used for provider valuation.
    pub base_currency: Option<CurrencyCode>,
    /// Provider exchange rate used for valuation.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub fx_rate: Option<Decimal>,
    /// Provider market value converted to the base currency.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub base_currency_market_value: Option<Decimal>,
    /// Options strategy text on account position evidence; no trading capability implied.
    pub option_strategy: Option<String>,
    /// Event outcome text on read-only account evidence.
    pub event_outcome: Option<String>,
    /// Provider leg evidence as returned by the account route, in source order.
    #[serde(default, deserialize_with = "wire::optional_objects")]
    pub legs: Option<Vec<PositionLeg>>,
    /// Item-level evidence within a holding. Items are not additional positions.
    #[serde(default, deserialize_with = "wire::optional_objects")]
    pub items: Option<Vec<PositionItem>>,
}

/// An item within a reported position, preserving its own instrument and tax evidence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct PositionItem {
    /// Identity within the parent position.
    pub item_id: PositionItemId,
    /// Provider instrument identifier.
    pub instrument_id: InstrumentId,
    /// Exact item symbol.
    pub symbol: PositionSymbol,
    /// Full security name, when reported.
    pub symbol_name: Option<String>,
    /// Exchange as reported on this item.
    pub exchange_code: String,
    /// Japan account tax classification for this item.
    pub account_tax_type: Option<AccountTaxType>,
    /// Provider-reported side code.
    pub side: String,
    /// Quantity as reported on the item.
    #[serde(deserialize_with = "wire::decimal")]
    pub quantity: Decimal,
    /// Available quantity, including exact scientific decimal text.
    #[serde(deserialize_with = "wire::scientific_decimal")]
    pub available_quantity: Decimal,
    /// Cost price as reported on the item.
    #[serde(deserialize_with = "wire::decimal")]
    pub cost_price: Decimal,
    /// Market value in the holding currency.
    #[serde(deserialize_with = "wire::decimal")]
    pub market_value: Decimal,
    /// Provider exercise price field. Its presence does not identify an option.
    #[serde(default, deserialize_with = "wire::optional_scientific_decimal")]
    pub option_exercise_price: Option<Decimal>,
    /// Reported contract multiplier, without inferring a pricing model.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub option_contract_multiplier: Option<Decimal>,
    /// Deliverable quantity reported by the provider.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub option_contract_deliverable: Option<Decimal>,
}

/// Japan account tax classification, also required when submitting US equity orders there.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccountTaxType {
    /// General account tax classification.
    General,
    /// Specific account tax classification.
    Specific,
}

/// Read-only leg evidence embedded in regional account positions.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct PositionLeg {
    /// Provider leg identity, when supplied.
    pub leg_id: Option<PositionLegId>,
    /// Security symbol as reported on the leg.
    pub symbol: StockSymbol,
    /// Leg quantity.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub quantity: Option<Decimal>,
    /// Option type as reported; read-only account evidence.
    pub option_type: Option<String>,
    /// Provider option expiration date text.
    pub option_expire_date: Option<String>,
    /// Option exercise price.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub option_exercise_price: Option<Decimal>,
    /// Shares per option contract.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub option_contract_multiplier: Option<Decimal>,
    /// Number of shares delivered per contract.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub option_contract_deliverable: Option<Decimal>,
    /// Provider expiration type text.
    pub expiration_type: Option<String>,
}
