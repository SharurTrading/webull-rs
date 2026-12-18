// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Validated order submissions and query filters.

use serde::{Deserialize, Serialize};

use crate::{
    Timestamp,
    market_data::StockSymbol,
    trading_account::{AccountId, AccountTaxType},
};

use super::{
    ClientOrderId, EntrustType, OrderCashAmount, OrderPaginationKey, OrderPrice, OrderQuantity,
    OrderRequestError, OrderSide, OrderTradingSession, OrderType, TimeInForce,
};

/// A supported order type together with its required price fields. The shape
/// cannot omit a required limit or stop price, nor attach a price to a market order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OrderKind {
    /// Market order.
    Market,
    /// Limit order with a positive exact price.
    Limit {
        /// Limit price.
        limit_price: OrderPrice,
    },
    /// Stop loss order with a positive exact price.
    StopLoss {
        /// Trigger price.
        stop_price: OrderPrice,
    },
    /// Stop loss limit order with both required positive prices.
    StopLossLimit {
        /// Limit price.
        limit_price: OrderPrice,
        /// Trigger price.
        stop_price: OrderPrice,
    },
}

impl OrderKind {
    /// Returns the provider order type represented by these price fields.
    #[must_use]
    pub const fn order_type(self) -> OrderType {
        match self {
            Self::Market => OrderType::Market,
            Self::Limit { .. } => OrderType::Limit,
            Self::StopLoss { .. } => OrderType::StopLoss,
            Self::StopLossLimit { .. } => OrderType::StopLossLimit,
        }
    }

    pub(super) const fn limit_price(self) -> Option<OrderPrice> {
        match self {
            Self::Limit { limit_price } | Self::StopLossLimit { limit_price, .. } => {
                Some(limit_price)
            }
            Self::Market | Self::StopLoss { .. } => None,
        }
    }
    pub(super) const fn stop_price(self) -> Option<OrderPrice> {
        match self {
            Self::StopLoss { stop_price } | Self::StopLossLimit { stop_price, .. } => {
                Some(stop_price)
            }
            Self::Market | Self::Limit { .. } => None,
        }
    }
}

/// One sizing method, never both quantity and cash amount in the same order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OrderSize {
    /// Order by positive share quantity (including fractional shares).
    Quantity(OrderQuantity),
    /// Order by positive total cash amount for fractional US equities.
    CashAmount(OrderCashAmount),
}

impl OrderSize {
    /// Returns the corresponding `entrust_type` field.
    #[must_use]
    pub const fn entrust_type(self) -> EntrustType {
        match self {
            Self::Quantity(_) => EntrustType::Quantity,
            Self::CashAmount(_) => EntrustType::Amount,
        }
    }
    pub(super) const fn quantity(self) -> Option<OrderQuantity> {
        match self {
            Self::Quantity(quantity) => Some(quantity),
            Self::CashAmount(_) => None,
        }
    }
    pub(super) const fn total_cash_amount(self) -> Option<OrderCashAmount> {
        match self {
            Self::CashAmount(amount) => Some(amount),
            Self::Quantity(_) => None,
        }
    }
}

/// One normal US equity order, expressed using validated request values.
#[derive(Clone, Debug)]
pub struct NewOrder {
    pub(super) client_order_id: ClientOrderId,
    pub(super) symbol: StockSymbol,
    pub(super) side: OrderSide,
    pub(super) kind: OrderKind,
    pub(super) size: OrderSize,
    pub(super) support_trading_session: OrderTradingSession,
    pub(super) time_in_force: TimeInForce,
    pub(super) japan: Option<JapanEquitySettings>,
}

impl NewOrder {
    /// Builds a normal equity order without synthesizing identity, prices,
    /// sizing, session, side, or duration. The provider determines account
    /// permissions and supported combinations such as short and fractional orders.
    #[must_use]
    pub fn new(
        client_order_id: ClientOrderId,
        symbol: StockSymbol,
        side: OrderSide,
        kind: OrderKind,
        sizing: OrderSize,
        support_trading_session: OrderTradingSession,
        time_in_force: TimeInForce,
    ) -> Self {
        Self {
            client_order_id,
            symbol,
            side,
            kind,
            size: sizing,
            support_trading_session,
            time_in_force,
            japan: None,
        }
    }

    /// Supplies the explicit Japan US-equity order settings. Required for
    /// orders routed through Japan; rejected by other regional deployments.
    #[must_use]
    pub fn with_japan_settings(mut self, settings: JapanEquitySettings) -> Self {
        self.japan = Some(settings);
        self
    }

    /// Returns the caller-supplied order identity.
    #[must_use]
    pub fn client_order_id(&self) -> &ClientOrderId {
        &self.client_order_id
    }
}

/// Trade currency for a Japan cash-account purchase of US equities.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[non_exhaustive]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum JapanTradeCurrency {
    /// Japanese yen.
    Jpy,
    /// US dollars.
    Usd,
}

/// Japan-specific US-equity request fields. The caller supplies account tax
/// classification explicitly; the venue determines account eligibility.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JapanEquitySettings {
    pub(super) account_tax_type: AccountTaxType,
    pub(super) trade_currency: Option<JapanTradeCurrency>,
}

impl JapanEquitySettings {
    /// Selects the required account tax classification without inferring it.
    #[must_use]
    pub const fn new(account_tax_type: AccountTaxType) -> Self {
        Self {
            account_tax_type,
            trade_currency: None,
        }
    }

    /// Selects the trade currency for a cash-account purchase of a US stock.
    /// The caller is responsible for knowing whether the account is a cash account.
    #[must_use]
    pub const fn with_trade_currency(mut self, currency: JapanTradeCurrency) -> Self {
        self.trade_currency = Some(currency);
        self
    }
}

/// A single normal stock order and its account. The wire carries the order in
/// `new_orders`, but no batch or combination entry is exposed.
#[derive(Clone, Debug)]
pub struct NewOrderRequest {
    pub(super) account_id: AccountId,
    pub(super) order: NewOrder,
}

impl NewOrderRequest {
    /// Associates a validated order with the caller's explicit account.
    #[must_use]
    pub fn new(account_id: AccountId, order: NewOrder) -> Self {
        Self { account_id, order }
    }

    /// Returns the account identity.
    #[must_use]
    pub fn account_id(&self) -> &AccountId {
        &self.account_id
    }
    /// Returns the requested order.
    #[must_use]
    pub fn order(&self) -> &NewOrder {
        &self.order
    }
}

/// Replacement changes for a previously API-placed normal order. The API
/// modifies an existing client order identity; this request does not create a
/// new identity or claim the original order's business state is known.
#[derive(Clone, Debug)]
pub struct ReplaceOrderRequest {
    pub(super) account_id: AccountId,
    pub(super) client_order_id: ClientOrderId,
    pub(super) quantity: Option<OrderQuantity>,
    pub(super) limit_price: Option<OrderPrice>,
    pub(super) stop_price: Option<OrderPrice>,
}

impl ReplaceOrderRequest {
    /// Starts a replacement for an explicit account and prior API order identity.
    pub fn builder(
        account_id: AccountId,
        client_order_id: ClientOrderId,
    ) -> ReplaceOrderRequestBuilder {
        ReplaceOrderRequestBuilder(Self {
            account_id,
            client_order_id,
            quantity: None,
            limit_price: None,
            stop_price: None,
        })
    }
}

/// Builder validating that a replacement actually contains at least one change.
#[derive(Clone, Debug)]
#[must_use]
pub struct ReplaceOrderRequestBuilder(ReplaceOrderRequest);

impl ReplaceOrderRequestBuilder {
    /// Changes the requested total quantity.
    pub fn quantity(mut self, quantity: OrderQuantity) -> Self {
        self.0.quantity = Some(quantity);
        self
    }
    /// Changes the requested limit price.
    pub fn limit_price(mut self, price: OrderPrice) -> Self {
        self.0.limit_price = Some(price);
        self
    }
    /// Changes the requested stop price.
    pub fn stop_price(mut self, price: OrderPrice) -> Self {
        self.0.stop_price = Some(price);
        self
    }
    /// Creates the validated replacement request.
    ///
    /// # Errors
    ///
    /// A request without any changes is rejected locally.
    pub fn build(self) -> Result<ReplaceOrderRequest, OrderRequestError> {
        let request = self.0;
        if request.quantity.is_none()
            && request.limit_price.is_none()
            && request.stop_price.is_none()
        {
            return Err(OrderRequestError::EmptyReplacement);
        }
        Ok(request)
    }
}

/// A cancel request targeting a known client-assigned ID of an API-placed order.
#[derive(Clone, Debug, Serialize)]
pub struct CancelOrderRequest {
    pub(super) account_id: AccountId,
    pub(super) client_order_id: ClientOrderId,
}

impl CancelOrderRequest {
    /// Associates the caller's order identity with its account.
    #[must_use]
    pub fn new(account_id: AccountId, client_order_id: ClientOrderId) -> Self {
        Self {
            account_id,
            client_order_id,
        }
    }
}

/// A cursor-paginated open-orders query.
#[derive(Clone, Debug)]
pub struct OpenOrdersRequest {
    pub(super) account_id: AccountId,
    pub(super) pagination_key: Option<OrderPaginationKey>,
}

impl OpenOrdersRequest {
    /// Creates the first-page query for an account.
    #[must_use]
    pub fn new(account_id: AccountId) -> Self {
        Self {
            account_id,
            pagination_key: None,
        }
    }
    /// Supplies the exact cursor from the preceding page.
    #[must_use]
    pub fn with_pagination_key(mut self, key: OrderPaginationKey) -> Self {
        self.pagination_key = Some(key);
        self
    }
}

/// A history query preserving optional UTC millisecond bounds and the cursor.
/// Omitting bounds retains the venue's documented last-seven-days policy.
#[derive(Clone, Debug)]
pub struct OrderHistoryRequest {
    pub(super) account_id: AccountId,
    pub(super) start_time: Option<String>,
    pub(super) end_time: Option<String>,
    pub(super) pagination_key: Option<OrderPaginationKey>,
}

impl OrderHistoryRequest {
    /// Starts a history query. No local time range is fabricated.
    pub fn builder(account_id: AccountId) -> OrderHistoryRequestBuilder {
        OrderHistoryRequestBuilder {
            account_id,
            start: None,
            end: None,
            pagination_key: None,
        }
    }
}

/// Builder for documented optional history filters. The venue enforces its
/// regional look-back policy using venue time (AU documents six months;
/// the US reference documents history available from 2018-05-21).
#[derive(Clone, Debug)]
#[must_use]
pub struct OrderHistoryRequestBuilder {
    account_id: AccountId,
    start: Option<Timestamp>,
    end: Option<Timestamp>,
    pagination_key: Option<OrderPaginationKey>,
}

fn format_history_time(value: Timestamp) -> Result<String, OrderRequestError> {
    if value.subsec_nanosecond() % 1_000_000 != 0 {
        return Err(OrderRequestError::TimestampPrecision);
    }
    let formatted = jiff::fmt::strtime::format("%Y-%m-%dT%H:%M:%S%.3fZ", value)
        .map_err(|_| OrderRequestError::TimestampPrecision)?;
    if formatted.len() != 24 || !formatted.as_bytes()[..4].iter().all(u8::is_ascii_digit) {
        return Err(OrderRequestError::TimestampPrecision);
    }
    Ok(formatted)
}

impl OrderHistoryRequestBuilder {
    /// Sets the query start, transmitted with exact UTC milliseconds.
    pub fn start_time(mut self, value: Timestamp) -> Self {
        self.start = Some(value);
        self
    }
    /// Sets the optional query end, transmitted with exact UTC milliseconds.
    pub fn end_time(mut self, value: Timestamp) -> Self {
        self.end = Some(value);
        self
    }
    /// Sets the continuation cursor from the preceding page.
    pub fn pagination_key(mut self, key: OrderPaginationKey) -> Self {
        self.pagination_key = Some(key);
        self
    }
    /// Completes a validated history request, refusing sub-millisecond inputs
    /// rather than silently rounding them for the wire.
    ///
    /// # Errors
    ///
    /// Returns an error when either timestamp loses precision or the range is reversed.
    pub fn build(self) -> Result<OrderHistoryRequest, OrderRequestError> {
        if self
            .start
            .zip(self.end)
            .is_some_and(|(start, end)| start > end)
        {
            return Err(OrderRequestError::HistoryRange);
        }
        Ok(OrderHistoryRequest {
            account_id: self.account_id,
            start_time: self.start.map(format_history_time).transpose()?,
            end_time: self.end.map(format_history_time).transpose()?,
            pagination_key: self.pagination_key,
        })
    }
}
