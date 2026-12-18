// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Typed order wire responses and supported AU order values.

use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Visitor},
};

use crate::{Decimal, Timestamp, VenueMessage, core::wire, market_data::StockSymbol};

use super::{ClientOrderId, OrderId, OrderPaginationKey};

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
}

fn timestamp<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
    struct TimeVisitor;
    impl Visitor<'_> for TimeVisitor {
        type Value = Timestamp;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an ISO8601 UTC order timestamp")
        }
        fn visit_str<E: de::Error>(self, value: &str) -> Result<Timestamp, E> {
            value
                .parse::<Timestamp>()
                .or_else(|_| {
                    jiff::fmt::strtime::parse("%Y-%m-%dT%H:%M:%S%.f%z", value)
                        .and_then(|time| time.to_timestamp())
                })
                .map_err(|_| E::custom("invalid order timestamp"))
        }
    }
    deserializer.deserialize_str(TimeVisitor)
}

#[derive(Deserialize)]
#[serde(transparent)]
struct OrderTime(#[serde(deserialize_with = "timestamp")] Timestamp);

fn optional_timestamp<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    Option::<OrderTime>::deserialize(deserializer).map(|value| value.map(|time| time.0))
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
    /// Order placement time.
    #[serde(deserialize_with = "timestamp")]
    pub place_time: Timestamp,
    /// Most recent fill time, when supplied.
    #[serde(default, deserialize_with = "optional_timestamp")]
    pub filled_time: Option<Timestamp>,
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
    /// Caller-assigned identifier for this normal order.
    pub client_order_id: ClientOrderId,
    /// Provider combination type.
    pub combo_type: OrderComboType,
    /// The single order in the provider envelope.
    pub order: T,
}

/// One cursor-paginated page of history or open orders.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderPage {
    /// Order rows in provider response order.
    pub data: Vec<OrderGroup<ListedOrder>>,
    /// Opaque next-page cursor, absent on the final page.
    pub pagination_key: Option<OrderPaginationKey>,
}
