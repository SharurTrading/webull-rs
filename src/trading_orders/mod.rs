// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Regional normal single orders for US stocks and ETFs.
//!
//! The client preserves provider identifiers, results, and uncertainty. The
//! caller owns order intent, accounting, position state, and reconciliation.

mod executions;
mod identity;
mod models;
mod mutation;
mod requests;
mod rest;

pub use executions::{
    ExecutionOrderType, ExecutionStatus, ExecutionType, OrderExecution, OrderExecutionPage,
    OrderExecutionsRequest, OrderExecutionsRequestBuilder,
};
pub use identity::{
    ClientOrderId, ComboOrderId, ExecutionId, OrderCashAmount, OrderId, OrderPaginationKey,
    OrderPrice, OrderQuantity, OrderRequestError, TradeId,
};
pub use models::{
    Commission, DetailedOrder, EntrustType, Fee, ListedComboType, ListedOrder, OrderComboType,
    OrderDetails, OrderEvidenceCode, OrderGroup, OrderInstrumentType, OrderPage, OrderPageEntry,
    OrderSide, OrderStatus, OrderTradingSession, OrderType, OutsideScopeOrder,
    OutsideScopeOrderGroup, OutsideScopeReason, PreviewEstimate, PreviewFeeDetail, TimeInForce,
    UnknownOrderStatus,
};
pub use mutation::{
    AcknowledgmentBodyState, AcknowledgmentFieldState, OrderAcknowledgment,
    OrderAcknowledgmentEvidence, OrderAdmission, OrderDisposition, OrderMutation,
    OrderMutationError,
};
pub use requests::{
    CancelOrderRequest, JapanEquitySettings, JapanTradeCurrency, NewOrder, NewOrderRequest,
    OpenOrdersRequest, OrderHistoryRequest, OrderHistoryRequestBuilder, OrderKind, OrderSize,
    ReplaceOrderRequest, ReplaceOrderRequestBuilder,
};
