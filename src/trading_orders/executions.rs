// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Hong Kong order execution history, including non-fill lifecycle records.

use serde::{Deserialize, Deserializer, de};
use zeroize::Zeroizing;

use crate::{
    Date, Decimal, DecodeFailure, Error, Timestamp, core::wire, market_data::StockSymbol,
    trading_account::AccountId,
};

use super::{
    ClientOrderId, ExecutionId, OrderEvidenceCode, OrderId, OrderPaginationKey, OrderRequestError,
    OrderSide,
};

/// One page of account execution history with explicit optional filters.
#[derive(Clone, Debug)]
pub struct OrderExecutionsRequest {
    pub(super) account_id: AccountId,
    pub(super) client_order_id: Option<ClientOrderId>,
    pub(super) dates: Option<(Date, Date)>,
    pub(super) pagination_key: Option<OrderPaginationKey>,
}

impl OrderExecutionsRequest {
    /// Starts a request for the specified account. Omitted filters use Webull's defaults.
    pub fn builder(account_id: AccountId) -> OrderExecutionsRequestBuilder {
        OrderExecutionsRequestBuilder(Self {
            account_id,
            client_order_id: None,
            dates: None,
            pagination_key: None,
        })
    }

    pub(super) fn decode(
        &self,
        operation: &'static str,
        body: &[u8],
    ) -> Result<OrderExecutionPage, Error> {
        let page: OrderExecutionPage = wire::decode_object(operation, body)?;
        let invalid = |field| Error::Decode {
            operation,
            failure: DecodeFailure::InvalidField(field),
        };
        for row in &page.data {
            if self
                .client_order_id
                .as_ref()
                .is_some_and(|id| *id != row.client_order_id)
            {
                return Err(invalid("client_order_id"));
            }
            if let Some((start, end)) = self.dates {
                let date = jiff::tz::Offset::UTC.to_datetime(row.execution_time).date();
                if !(start..=end).contains(&date) {
                    return Err(invalid("execution_time"));
                }
            }
        }
        Ok(page)
    }
}

/// Paired inclusive date bounds, an optional order identifier and an opaque cursor.
#[derive(Clone, Debug)]
#[must_use]
pub struct OrderExecutionsRequestBuilder(OrderExecutionsRequest);

impl OrderExecutionsRequestBuilder {
    /// Restricts results to the original client order identifier.
    pub fn client_order_id(mut self, id: ClientOrderId) -> Self {
        self.0.client_order_id = Some(id);
        self
    }

    /// Selects both endpoints of an inclusive UTC calendar-date range.
    pub fn date_range(mut self, start: Date, end: Date) -> Self {
        self.0.dates = Some((start, end));
        self
    }

    /// Continues the same account and filters with the previous page's cursor.
    pub fn pagination_key(mut self, key: OrderPaginationKey) -> Self {
        self.0.pagination_key = Some(key);
        self
    }

    /// Validates the request without computing a local default date.
    ///
    /// # Errors
    /// Refuses a reversed interval or a year outside the four-digit wire format.
    pub fn build(self) -> Result<OrderExecutionsRequest, OrderRequestError> {
        if self
            .0
            .dates
            .is_some_and(|(start, end)| start.year() < 0 || start > end)
        {
            return Err(OrderRequestError::ExecutionDates);
        }
        Ok(self.0)
    }
}

macro_rules! execution_codes {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $code:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Deserialize, Eq, PartialEq)]
        #[serde(from = "OrderEvidenceCode")]
        #[non_exhaustive]
        pub enum $name {
            $(
                #[doc = concat!("Provider code `", $code, "`.")]
                $variant,
            )+
            /// Unrecognized provider text retained without an inferred outcome.
            Unknown(OrderEvidenceCode),
        }

        impl From<OrderEvidenceCode> for $name {
            fn from(code: OrderEvidenceCode) -> Self {
                match code.expose_sensitive_text() {
                    $($code => Self::$variant,)+
                    _ => Self::Unknown(code),
                }
            }
        }
    }
}

execution_codes! {
    /// Order state at the time Webull recorded the execution.
    ExecutionStatus {
        Pending => "PENDING",
        Canceled => "CANCELED",
        Failed => "FAILED",
        Filled => "FILLED",
        PartialFilled => "PARTIAL_FILLED",
        New => "NEW",
        DoneForDay => "DONE_FOR_DAY",
        Replace => "REPLACE",
        Suspended => "SUSPENDED",
        PendingNew => "PENDING_NEW",
    }
}

execution_codes! {
    /// Reported action, including order state changes without a trade.
    ExecutionType {
        New => "NEW",
        PartialFill => "PARTIAL_FILL",
        Fill => "FILL",
        DoneForDay => "DONE_FOR_DAY",
        Canceled => "CANCELED",
        Replace => "REPLACE",
        PendingCancel => "PENDING_CANCEL",
        Stopped => "STOPPED",
        Rejected => "REJECTED",
        Suspended => "SUSPENDED",
        PendingNew => "PENDING_NEW",
        Calculated => "CALCULATED",
        Expired => "EXPIRED",
        Restated => "RESTATED",
        PendingReplace => "PENDING_REPLACE",
        TriggeredTrailingStop => "TRIGGERED_TRAILING_STOP",
    }
}

execution_codes! {
    /// Historical order type. A response code grants no submission capability.
    ExecutionOrderType {
        Limit => "LIMIT",
        Market => "MARKET",
        StopLoss => "STOP_LOSS",
        StopLossLimit => "STOP_LOSS_LIMIT",
        EnhancedLimit => "ENHANCED_LIMIT",
        AtAuction => "AT_AUCTION",
        AtAuctionLimit => "AT_AUCTION_LIMIT",
        MarketOnOpen => "MARKET_ON_OPEN",
        MarketOnClose => "MARKET_ON_CLOSE",
        TrailingStopLoss => "TRAILING_STOP_LOSS",
        TrailingStopLossLimit => "TRAILING_STOP_LOSS_LIMIT",
        TouchMkt => "TOUCH_MKT",
        TouchLmt => "TOUCH_LMT",
        OddLotLimit => "ODD_LOT_LIMIT",
    }
}

fn execution_time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
    let text = String::deserialize(deserializer)?;
    let invalid =
        || de::Error::custom("expected a UTC execution time with three fractional digits");
    let time = text.parse::<Timestamp>().map_err(|_| invalid())?;
    let canonical =
        jiff::fmt::strtime::format("%Y-%m-%dT%H:%M:%S%.3fZ", time).map_err(|_| invalid())?;
    if text != canonical {
        return Err(invalid());
    }
    Ok(time)
}

fn quantity<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Decimal>, D::Error> {
    let value = wire::optional_decimal(deserializer)?;
    if value.is_some_and(|number| number < Decimal::ZERO) {
        return Err(de::Error::custom("negative execution quantity"));
    }
    Ok(value)
}

fn limit_price<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Decimal>, D::Error> {
    let Some(value) = Option::<String>::deserialize(deserializer)?.map(Zeroizing::new) else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }
    Decimal::from_str_exact(&value)
        .map(Some)
        .map_err(|_| de::Error::custom("invalid exact limit price"))
}

/// A Hong Kong execution record scoped to the requested account.
/// A single order can have multiple executions, including non-fill reports.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderExecution {
    /// Unique identifier of this execution report.
    pub execution_id: ExecutionId,
    /// System-assigned identity of the order.
    pub order_id: OrderId,
    /// Caller-assigned identity of the order.
    pub client_order_id: ClientOrderId,
    /// Instrument symbol as reported.
    pub symbol: StockSymbol,
    /// Execution instant in UTC, with millisecond precision.
    #[serde(deserialize_with = "execution_time")]
    pub execution_time: Timestamp,
    /// Order status at this instant.
    pub status: ExecutionStatus,
    /// Type of this execution report.
    pub execution_type: ExecutionType,
    /// Reported trade direction.
    pub side: OrderSide,
    /// Historical order type.
    pub order_type: ExecutionOrderType,
    /// Total order quantity submitted.
    #[serde(default, deserialize_with = "quantity")]
    pub total_quantity: Option<Decimal>,
    /// Limit price when supplied. Market orders may carry an empty string.
    #[serde(default, deserialize_with = "limit_price")]
    pub limit_price: Option<Decimal>,
    /// Quantity filled in this particular execution.
    #[serde(default, deserialize_with = "quantity")]
    pub filled_quantity: Option<Decimal>,
    /// Average price for this particular execution.
    #[serde(default, deserialize_with = "wire::optional_decimal")]
    pub filled_price: Option<Decimal>,
    /// Quantity remaining immediately after this execution.
    #[serde(default, deserialize_with = "quantity")]
    pub leaves_qty: Option<Decimal>,
    /// Cumulative filled quantity across the order's executions.
    #[serde(default, deserialize_with = "quantity")]
    pub total_filled_qty: Option<Decimal>,
}

/// One execution query response in provider order. Page boundaries imply no replay coverage.
#[derive(Debug, Deserialize, Eq, PartialEq)]
#[non_exhaustive]
pub struct OrderExecutionPage {
    /// All returned records, including state changes without a fill.
    #[serde(deserialize_with = "wire::objects")]
    pub data: Vec<OrderExecution>,
    /// Opaque key for the next request, absent on the last page.
    pub pagination_key: Option<OrderPaginationKey>,
}
