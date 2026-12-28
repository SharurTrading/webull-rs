// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Typed order wire responses and supported AU order values.

use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Visitor},
};
use zeroize::Zeroize;

use crate::trading_account::AccountTaxType;
use crate::{Decimal, Timestamp, VenueMessage, core::wire, market_data::StockSymbol};

use super::{ClientOrderId, ComboOrderId, OrderId, OrderPaginationKey, TradeId};

/// Supported US equity order sides, as listed by the AU order route schemas.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OrderSide {
    /// Buy (`BUY`).
    Buy,
    /// Sell (`SELL`).
    Sell,
    /// Sell short (`SHORT`); account and venue permissions govern acceptance.
    Short,
}

/// Supported order types for US equities.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OrderType {
    /// Market order (`MARKET`).
    Market,
    /// Limit order (`LIMIT`).
    Limit,
    /// Stop loss (`STOP_LOSS`).
    StopLoss,
    /// Stop loss limit (`STOP_LOSS_LIMIT`).
    StopLossLimit,
}

/// The order's requested duration in the venue.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TimeInForce {
    /// Trading day (`DAY`).
    Day,
    /// Good-till-canceled (`GTC`).
    Gtc,
    /// Immediate-or-cancel (`IOC`), regional read evidence outside the submission ceiling.
    Ioc,
    /// Good-till-date (`GTD`), regional read evidence outside the submission ceiling.
    Gtd,
    /// Fill-or-kill (`FOK`), regional read evidence outside the submission ceiling.
    Fok,
}

/// Trading scope requested for a US equity order; distinct from an observed
/// market-data session or exchange calendar.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OrderTradingSession {
    /// Regular trading hours only (`CORE`).
    Core,
    /// Includes extended hours (`ALL`).
    All,
    /// Night trading only (`NIGHT`).
    Night,
    /// Includes overnight hours (`ALL_DAY`).
    AllDay,
    /// Legacy Hong Kong response spelling (`Y`); unavailable for US equity submission.
    #[serde(rename = "Y")]
    LegacyYes,
    /// Legacy Hong Kong response spelling (`N`); unavailable for US equity submission.
    #[serde(rename = "N")]
    LegacyNo,
}

/// The provider's reported order sizing method.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum EntrustType {
    /// Specified in shares (`QTY`).
    #[serde(rename = "QTY")]
    Quantity,
    /// Specified in cash (`AMOUNT`).
    #[serde(rename = "AMOUNT")]
    Amount,
}

/// The only AU-supported order combination in this client.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum OrderComboType {
    /// Normal single order (`NORMAL`).
    #[serde(rename = "NORMAL")]
    Normal,
}

/// Order instrument type reported by the provider. The AU response schema
/// lists `EQUITY` and uses `STOCK` in an example; both are preserved exactly.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OrderInstrumentType {
    /// Equity (`EQUITY`).
    Equity,
    /// Stock (`STOCK`), as seen in the AU reference example.
    Stock,
}

/// Exact evidence of an unrecognized provider order status. Unknown text is
/// untrusted, redacted from formatting, and zeroized on drop.
#[derive(Debug, Eq, PartialEq)]
pub struct UnknownOrderStatus(VenueMessage);

impl UnknownOrderStatus {
    /// Returns the exact unknown value explicitly. It carries no business outcome.
    #[must_use]
    pub fn expose_sensitive_text(&self) -> &str {
        self.0.expose_sensitive_text()
    }
}

/// Exact provider text used as read-only order-scope evidence. It is
/// redacted and zeroized, and does not grant permission to trade a product.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(try_from = "String")]
pub struct OrderEvidenceCode(VenueMessage);

impl TryFrom<String> for OrderEvidenceCode {
    type Error = &'static str;

    fn try_from(mut value: String) -> Result<Self, Self::Error> {
        if value.is_empty() || value.chars().any(char::is_control) {
            value.zeroize();
            return Err("invalid provider order evidence");
        }
        Ok(Self(VenueMessage::new(value)))
    }
}

impl OrderEvidenceCode {
    /// Returns the original provider text explicitly; never log it automatically.
    #[must_use]
    pub fn expose_sensitive_text(&self) -> &str {
        self.0.expose_sensitive_text()
    }
}

/// Status reported by Webull's order endpoints. An unrecognized status is never
/// decoded to a known rejection, acceptance, or fill status.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OrderStatus {
    /// Pending (`PENDING`).
    Pending,
    /// Submitted (`SUBMITTED`).
    Submitted,
    /// Canceled (`CANCELED`).
    Canceled,
    /// Canceled (`CANCELLED`), as documented in US, BR and MX REST references.
    Cancelled,
    /// Fully filled (`FILLED`).
    Filled,
    /// Failed (`FAILED`).
    Failed,
    /// Partially filled (`PARTIAL_FILLED`).
    PartialFilled,
    /// Future status with no known business meaning.
    Unknown(UnknownOrderStatus),
}

impl OrderStatus {
    /// Returns a documented status name, or `None` for an unknown status.
    #[must_use]
    pub const fn known_value(&self) -> Option<&'static str> {
        match self {
            Self::Pending => Some("PENDING"),
            Self::Submitted => Some("SUBMITTED"),
            Self::Canceled => Some("CANCELED"),
            Self::Cancelled => Some("CANCELLED"),
            Self::Filled => Some("FILLED"),
            Self::Failed => Some("FAILED"),
            Self::PartialFilled => Some("PARTIAL_FILLED"),
            Self::Unknown(_) => None,
        }
    }
}

impl<'de> Deserialize<'de> for OrderStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StatusVisitor;
        impl Visitor<'_> for StatusVisitor {
            type Value = OrderStatus;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an order status string")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if value.is_empty() {
                    return Err(E::custom("empty order status"));
                }
                Ok(match value {
                    "PENDING" => OrderStatus::Pending,
                    "SUBMITTED" => OrderStatus::Submitted,
                    "CANCELED" => OrderStatus::Canceled,
                    "CANCELLED" => OrderStatus::Cancelled,
                    "FILLED" => OrderStatus::Filled,
                    "FAILED" => OrderStatus::Failed,
                    "PARTIAL_FILLED" => OrderStatus::PartialFilled,
                    _ => OrderStatus::Unknown(UnknownOrderStatus(VenueMessage::new(
                        value.to_owned(),
                    ))),
                })
            }
        }
        deserializer.deserialize_str(StatusVisitor)
    }
}

/// Preview estimate. The provider's estimate may differ from actual execution
/// costs and fees; it establishes no order or fill outcome.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct PreviewEstimate {
    /// Estimated capital required.
    #[serde(deserialize_with = "wire::decimal")]
    pub estimated_cost: Decimal,
    /// Estimated transaction fees.
    #[serde(deserialize_with = "wire::decimal")]
    pub estimated_transaction_fee: Decimal,
    /// Hong Kong estimated fee breakdown.
    #[serde(default, deserialize_with = "optional_object")]
    pub estimated_transaction_fee_detail: Option<PreviewFeeDetail>,
}

/// Estimated fee breakdown documented by the Hong Kong preview response.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct PreviewFeeDetail {
    /// Estimated commission breakdown.
    #[serde(default, deserialize_with = "optional_object")]
    pub commission: Option<Commission>,
    /// Estimated itemized fee breakdown.
    #[serde(default, deserialize_with = "optional_objects")]
    pub fees: Option<Vec<Fee>>,
}

struct OrderTime<const ALLOW_MILLIS: bool>(Timestamp);

impl<'de, const ALLOW_MILLIS: bool> Deserialize<'de> for OrderTime<ALLOW_MILLIS> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TimeVisitor<const MILLIS: bool>;
        impl<const MILLIS: bool> Visitor<'_> for TimeVisitor<MILLIS> {
            type Value = Timestamp;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a Webull order timestamp")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Timestamp, E> {
                if MILLIS && value.len() == 13 && value.bytes().all(|byte| byte.is_ascii_digit()) {
                    let millis = value
                        .parse::<i64>()
                        .map_err(|_| E::custom("invalid order milliseconds"))?;
                    return Timestamp::from_millisecond(millis)
                        .map_err(|_| E::custom("invalid order milliseconds"));
                }
                value
                    .parse::<Timestamp>()
                    .or_else(|_| {
                        jiff::fmt::strtime::parse("%Y-%m-%dT%H:%M:%S%.f%z", value)
                            .and_then(|time| time.to_timestamp())
                    })
                    .map_err(|_| E::custom("invalid order timestamp"))
            }
        }
        deserializer
            .deserialize_str(TimeVisitor::<ALLOW_MILLIS>)
            .map(Self)
    }
}

fn optional_iso_time<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    Option::<OrderTime<false>>::deserialize(deserializer).map(|value| value.map(|time| time.0))
}

fn optional_timestamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    Option::<OrderTime<true>>::deserialize(deserializer).map(|value| value.map(|time| time.0))
}

/// Evidence common to order-history, open-order and order-detail records.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderDetails {
    /// Caller-assigned client order identifier.
    pub client_order_id: ClientOrderId,
    /// Venue order identifier.
    pub order_id: OrderId,
    /// Security symbol.
    pub symbol: StockSymbol,
    /// Order side.
    pub side: OrderSide,
    /// Provider-reported order status.
    pub status: OrderStatus,
    /// Provider order type.
    pub order_type: OrderType,
    /// Instrument type, when supplied.
    pub instrument_type: Option<OrderInstrumentType>,
    /// Explicit provider market code, when supplied.
    pub market: Option<OrderEvidenceCode>,
    /// Explicit provider product category, when supplied.
    pub category: Option<OrderEvidenceCode>,
    /// Provider option strategy discriminator, if supplied.
    pub option_strategy: Option<OrderEvidenceCode>,
    /// Provider algorithm discriminator, if supplied.
    pub algo_type: Option<OrderEvidenceCode>,
    /// Requested session scope, when supplied.
    pub support_trading_session: Option<OrderTradingSession>,
    /// Order duration.
    pub time_in_force: TimeInForce,
    /// Quantity filled, when supplied.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub filled_quantity: Option<Decimal>,
    /// Average transaction price, when supplied. Zero retains provider meaning.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub filled_price: Option<Decimal>,
    /// Order limit price, when supplied.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub limit_price: Option<Decimal>,
    /// Stop trigger price, when supplied.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub stop_price: Option<Decimal>,
    /// Order placement time using the AU and other regional `place_time` spelling.
    #[serde(default, deserialize_with = "optional_timestamp")]
    pub place_time: Option<Timestamp>,
    /// Placement time using the US, HK and JP `place_time_at` spelling.
    #[serde(default, deserialize_with = "optional_iso_time")]
    pub place_time_at: Option<Timestamp>,
    /// Most recent fill time using the `filled_time` spelling.
    #[serde(default, deserialize_with = "optional_timestamp")]
    pub filled_time: Option<Timestamp>,
    /// Most recent fill time using the `filled_time_at` spelling.
    #[serde(default, deserialize_with = "optional_iso_time")]
    pub filled_time_at: Option<Timestamp>,
    /// Account tax classification reported in Japan.
    pub account_tax_type: Option<AccountTaxType>,
    /// Provider margin type text reported in Japan.
    pub margin_type: Option<String>,
    /// Japan history execution identifier, where supplied.
    pub trade_id: Option<TradeId>,
}

/// One order returned by the open-orders or order-history route.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct ListedOrder {
    /// Common order and fill details.
    #[serde(flatten)]
    pub details: OrderDetails,
    /// Total order quantity, optional since the AU 2026-12-05 changelog update.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub total_quantity: Option<Decimal>,
    /// Sizing method, required by the US listing references.
    pub entrust_type: Option<EntrustType>,
}

fn optional_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::<wire::Object<T>>::deserialize(deserializer)
        .map(|object| object.map(|wire::Object(value)| value))
}

fn optional_objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Vec<T>>, D::Error> {
    Option::<Vec<wire::Object<T>>>::deserialize(deserializer).map(|objects| {
        objects.map(|values| {
            values
                .into_iter()
                .map(|wire::Object(value)| value)
                .collect()
        })
    })
}

/// One order returned by the order-detail route, which requires sizing method
/// and total quantity even when the listing routes may omit these fields.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct DetailedOrder {
    /// Common order and fill details.
    #[serde(flatten)]
    pub details: OrderDetails,
    /// Required order sizing method (`QTY` or `AMOUNT`).
    pub entrust_type: EntrustType,
    /// Required total number of units submitted for this order.
    #[serde(deserialize_with = "wire::decimal")]
    pub total_quantity: Decimal,
    /// Commission breakdown, when supplied.
    #[serde(default, deserialize_with = "optional_object")]
    pub commission: Option<Commission>,
    /// Fee breakdown, when supplied.
    #[serde(default, deserialize_with = "optional_objects")]
    pub fees: Option<Vec<Fee>>,
}

/// Commission evidence from order detail.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Commission {
    /// Actual commission collected.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub actual_commission: Option<Decimal>,
    /// Receivable commission.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub receivable_commission: Option<Decimal>,
}

/// Individual fee evidence from order detail.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct Fee {
    /// Provider fee type (for example `GST`), when supplied.
    #[serde(rename = "type")]
    pub fee_type: Option<String>,
    /// Actual fee collected.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub actual_value: Option<Decimal>,
    /// Receivable fee.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub receivable_value: Option<Decimal>,
}

/// Normal single-order envelope. The wire's array is validated to hold exactly
/// one order sharing the envelope's caller-assigned identity.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderGroup<T> {
    /// Caller-assigned identifier in the group envelope when provided.
    /// The US reference permits absence; the nested order retains its own ID.
    pub client_order_id: Option<ClientOrderId>,
    /// Provider combination identity, if independently supplied.
    pub combo_order_id: Option<ComboOrderId>,
    /// Provider combination type.
    pub combo_type: OrderComboType,
    /// The single order in the provider envelope.
    pub order: T,
}

/// Documented provider order-combination codes observed by listing routes.
/// Only NORMAL is supported for order submission.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ListedComboType {
    /// Normal single order.
    Normal,
    /// Master order in a combination.
    Master,
    /// Child order in a combination (the provider code is `SLAVE`).
    #[serde(rename = "SLAVE")]
    Child,
    /// Take-profit order in a combination.
    StopProfit,
    /// Stop-loss order in a combination.
    StopLoss,
    /// One triggers other.
    Oto,
    /// One cancels other.
    Oco,
    /// One triggers one cancels other.
    Otoco,
}

/// Positive provider evidence that an order listing row is outside the
/// supported normal US stock/ETF contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OutsideScopeReason {
    /// The provider returned a documented non-normal order combination.
    Combination,
    /// The provider returned another instrument product type.
    InstrumentType,
    /// The provider explicitly reported another market.
    Market,
    /// The provider explicitly reported another product category.
    Category,
    /// The provider reported an unsupported, documented order type.
    OrderType,
    /// The provider reported an algorithmic order.
    Algorithm,
    /// The provider reported a multi-leg option strategy.
    OptionStrategy,
}

/// Read-only identification and discriminator evidence from an order outside
/// the supported equity contract. It carries no trading or fill authority.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct OutsideScopeOrder {
    /// Nested caller order ID, when supplied.
    pub client_order_id: Option<ClientOrderId>,
    /// Nested venue order ID, when supplied.
    pub order_id: Option<OrderId>,
    /// Provider symbol text, when supplied.
    pub symbol: Option<OrderEvidenceCode>,
    /// Provider instrument type.
    pub instrument_type: Option<OrderEvidenceCode>,
    /// Explicit market code, when supplied.
    pub market: Option<OrderEvidenceCode>,
    /// Explicit product category, when supplied.
    pub category: Option<OrderEvidenceCode>,
    /// Provider order type.
    pub order_type: Option<OrderEvidenceCode>,
    /// Provider algorithm type, when supplied.
    pub algo_type: Option<OrderEvidenceCode>,
    /// Provider option strategy, when supplied.
    pub option_strategy: Option<OrderEvidenceCode>,
    /// Provider status text, retained without assigning business meaning.
    pub status: Option<OrderEvidenceCode>,
}

/// A group identified as outside the supported US equity contract by explicit
/// provider evidence. Group and nested order identities remain independent.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct OutsideScopeOrderGroup {
    /// Positive scope discriminator.
    pub reason: OutsideScopeReason,
    /// Provider combination type.
    pub combo_type: ListedComboType,
    /// Group caller order ID, if supplied.
    pub client_order_id: Option<ClientOrderId>,
    /// Provider combination identity, if supplied.
    pub combo_order_id: Option<ComboOrderId>,
    /// Nested identifying evidence in provider source order.
    pub orders: Vec<OutsideScopeOrder>,
}

/// One ordered listing entry. Equity rows are fully validated against the
/// supported NORMAL contract; known outside-scope groups retain only
/// read-only provider identity and discriminator evidence.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OrderPageEntry {
    /// In-scope normal order.
    Equity(Box<OrderGroup<ListedOrder>>),
    /// Positively identified outside-scope order group.
    OutsideScope(OutsideScopeOrderGroup),
}

/// One cursor-paginated page of history or open orders.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderPage {
    /// Order rows in provider response order.
    pub data: Vec<OrderPageEntry>,
    /// Opaque next-page cursor, absent on the final page.
    pub pagination_key: Option<OrderPaginationKey>,
}
