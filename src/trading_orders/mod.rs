// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! AU normal single orders for US stocks and ETFs.
//!
//! The client preserves provider identifiers, results, and uncertainty. The
//! caller owns order intent, accounting, position state, and reconciliation.

mod identity;
mod models;
mod mutation;
mod requests;
mod rest;

pub use identity::{
    ClientOrderId, OrderCashAmount, OrderId, OrderPaginationKey, OrderPrice, OrderQuantity,
    OrderRequestError,
};
pub use models::{
    Commission, DetailedOrder, EntrustType, Fee, ListedOrder, OrderComboType, OrderDetails,
    OrderGroup, OrderInstrumentType, OrderPage, OrderSide, OrderStatus, OrderTradingSession,
    OrderType, PreviewEstimate, TimeInForce, UnknownOrderStatus,
};
pub use mutation::{
    AcknowledgmentBodyState, AcknowledgmentFieldState, OrderAcknowledgment,
    OrderAcknowledgmentEvidence, OrderAdmission, OrderDisposition, OrderMutation,
    OrderMutationError,
};
pub use requests::{
    CancelOrderRequest, NewOrder, NewOrderRequest, OpenOrdersRequest, OrderHistoryRequest,
    OrderHistoryRequestBuilder, OrderKind, OrderSize, ReplaceOrderRequest,
    ReplaceOrderRequestBuilder,
};
