// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Native single-order HTTP contract bindings.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    Client, DecodeFailure, Error, RateLimitKind,
    client::{AdmissionClass, MutationRoute},
    core::wire,
    market_data::StockSymbol,
    trading_account::AccountId,
};

use super::{
    CancelOrderRequest, ClientOrderId, DetailedOrder, EntrustType, ListedOrder, NewOrder,
    NewOrderRequest, OpenOrdersRequest, OrderAcknowledgment, OrderAcknowledgmentEvidence,
    OrderAdmission, OrderCashAmount, OrderComboType, OrderDetails, OrderGroup, OrderHistoryRequest,
    OrderMutation, OrderMutationError, OrderPage, OrderPaginationKey, OrderPrice, OrderQuantity,
    OrderSide, OrderTradingSession, OrderType, PreviewEstimate, ReplaceOrderRequest, TimeInForce,
    mutation::{decode_ack, observe_ack},
};

const VERSION: &str = "v3";
const PREVIEW: &str = "preview_order";
const PLACE: &str = "place_order";
const REPLACE: &str = "replace_order";
const CANCEL: &str = "cancel_order";
const HISTORY: &str = "order_history";
const OPEN: &str = "open_orders";
const DETAIL: &str = "order_detail";

#[derive(Serialize)]
struct NewOrderBody<'a> {
    account_id: &'a AccountId,
    new_orders: [NewOrderWire<'a>; 1],
}

#[derive(Serialize)]
struct NewOrderWire<'a> {
    combo_type: OrderComboType,
    client_order_id: &'a ClientOrderId,
    instrument_type: &'static str,
    market: &'static str,
    symbol: &'a StockSymbol,
    order_type: OrderType,
    entrust_type: EntrustType,
    support_trading_session: OrderTradingSession,
    time_in_force: TimeInForce,
    side: OrderSide,
    #[serde(skip_serializing_if = "Option::is_none")]
    quantity: Option<OrderQuantity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_cash_amount: Option<OrderCashAmount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_price: Option<OrderPrice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_price: Option<OrderPrice>,
}

impl<'a> From<&'a NewOrder> for NewOrderWire<'a> {
    fn from(order: &'a NewOrder) -> Self {
        Self {
            combo_type: OrderComboType::Normal,
            client_order_id: &order.client_order_id,
            instrument_type: "EQUITY",
            market: "US",
            symbol: &order.symbol,
            order_type: order.kind.order_type(),
            entrust_type: order.size.entrust_type(),
            support_trading_session: order.support_trading_session,
            time_in_force: order.time_in_force,
            side: order.side,
            quantity: order.size.quantity(),
            total_cash_amount: order.size.total_cash_amount(),
            limit_price: order.kind.limit_price(),
            stop_price: order.kind.stop_price(),
        }
    }
}
impl<'a> From<&'a NewOrderRequest> for NewOrderBody<'a> {
    fn from(request: &'a NewOrderRequest) -> Self {
        Self {
            account_id: &request.account_id,
            new_orders: [(&request.order).into()],
        }
    }
}

#[derive(Serialize)]
struct ReplaceOrderBody<'a> {
    account_id: &'a AccountId,
    modify_orders: [ReplaceOrderWire<'a>; 1],
}

#[derive(Serialize)]
struct ReplaceOrderWire<'a> {
    client_order_id: &'a ClientOrderId,
    #[serde(skip_serializing_if = "Option::is_none")]
    quantity: Option<OrderQuantity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_price: Option<OrderPrice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_price: Option<OrderPrice>,
}

#[derive(Deserialize)]
struct GroupWire<T> {
    client_order_id: ClientOrderId,
    combo_type: OrderComboType,
    orders: Vec<wire::Object<T>>,
}

fn decode_failure(operation: &'static str, failure: DecodeFailure) -> Error {
    Error::Decode { operation, failure }
}

fn checked_group<T>(
    operation: &'static str,
    wire: GroupWire<T>,
    order_details: impl FnOnce(&T) -> &OrderDetails,
) -> Result<OrderGroup<T>, Error> {
    let [wire::Object(order)]: [wire::Object<T>; 1] = wire
        .orders
        .try_into()
        .map_err(|_| decode_failure(operation, DecodeFailure::InvalidField("orders")))?;
    let details = order_details(&order);
    if details.client_order_id != wire.client_order_id {
        return Err(decode_failure(
            operation,
            DecodeFailure::InvalidField("client_order_id"),
        ));
    }
    if matches!(
        details.order_type,
        OrderType::Limit | OrderType::StopLossLimit
    ) && details.limit_price.is_none()
    {
        return Err(decode_failure(
            operation,
            DecodeFailure::MissingField("limit_price"),
        ));
    }
    if matches!(
        details.order_type,
        OrderType::StopLoss | OrderType::StopLossLimit
    ) && details.stop_price.is_none()
    {
        return Err(decode_failure(
            operation,
            DecodeFailure::MissingField("stop_price"),
        ));
    }
    Ok(OrderGroup {
        client_order_id: wire.client_order_id,
        combo_type: wire.combo_type,
        order,
    })
}

#[derive(Deserialize)]
struct PageWire {
    data: Vec<wire::Object<GroupWire<ListedOrder>>>,
    pagination_key: Option<OrderPaginationKey>,
}
fn decode_page(operation: &'static str, body: &[u8]) -> Result<OrderPage, Error> {
    let wire::Object(wire): wire::Object<PageWire> = wire::decode(operation, body)?;
    let data = wire
        .data
        .into_iter()
        .map(|wire::Object(group)| checked_group(operation, group, |order| &order.details))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(OrderPage {
        data,
        pagination_key: wire.pagination_key,
    })
}

type Query = BTreeMap<String, Vec<String>>;
fn parameter(query: &mut Query, name: &str, value: &str) {
    query.insert(name.to_owned(), vec![value.to_owned()]);
}
fn account_query(account: &AccountId) -> Query {
    BTreeMap::from([("account_id".to_owned(), vec![account.as_str().to_owned()])])
}

impl Client {
    /// Requests a cost and fee estimate for one normal US equity order using
    /// the documented preview budget. An estimate creates no order or fill.
    ///
    /// # Errors
    ///
    /// Returns a typed pre-send, transport, venue, or decode failure.
    pub async fn preview_order(&self, request: &NewOrderRequest) -> Result<PreviewEstimate, Error> {
        let body = wire::encode(PREVIEW, &NewOrderBody::from(request))?;
        self.trading_post(
            PREVIEW,
            "/trading/orders/preview",
            VERSION,
            AdmissionClass::Ordinary(RateLimitKind::OrderPreview),
            body,
            |operation, body| {
                wire::decode::<wire::Object<PreviewEstimate>>(operation, body)
                    .map(|object| object.0)
            },
        )
        .await
    }

    /// Submits one validated normal US equity order, with caller-assigned identity.
    /// No mutation is retried automatically. A complete identity-checked HTTP 200
    /// acknowledgment describes venue acceptance; fill state remains separate.
    ///
    /// # Errors
    ///
    /// Returns an [`OrderMutationError`] with the original client order identity
    /// and definitive, unsent, partial-evidence or ambiguous classification. After
    /// ambiguous outcomes use venue queries to resolve order state before any
    /// subsequent order operation. Dropping the future does not cancel an order.
    pub async fn place_order(
        &self,
        request: &NewOrderRequest,
        admission: OrderAdmission,
    ) -> Result<OrderAcknowledgment, OrderMutationError> {
        self.mutate_order(
            OrderMutation::Place,
            &request.account_id,
            &request.order.client_order_id,
            &NewOrderBody::from(request),
            admission.into(),
        )
        .await
    }

    /// Requests a modification of one prior API-placed order. This is the
    /// native single replace operation and has one acknowledgment; it does not
    /// submit separate cancel and new-order legs.
    ///
    /// # Errors
    ///
    /// Returns an identity-preserving [`OrderMutationError`]. An ambiguous
    /// outcome requires venue reconciliation; this operation is never retried.
    pub async fn replace_order(
        &self,
        request: &ReplaceOrderRequest,
        admission: OrderAdmission,
    ) -> Result<OrderAcknowledgment, OrderMutationError> {
        let body = ReplaceOrderBody {
            account_id: &request.account_id,
            modify_orders: [ReplaceOrderWire {
                client_order_id: &request.client_order_id,
                quantity: request.quantity,
                limit_price: request.limit_price,
                stop_price: request.stop_price,
            }],
        };
        self.mutate_order(
            OrderMutation::Replace,
            &request.account_id,
            &request.client_order_id,
            &body,
            admission.into(),
        )
        .await
    }

    /// Requests cancellation of one prior API-placed order using exit admission.
    /// An acknowledgment establishes receipt of the request; use order reads
    /// or trade events to determine the final order status.
    ///
    /// # Errors
    ///
    /// Returns an identity-preserving [`OrderMutationError`] distinguishing known
    /// unsent refusal from ambiguous outcome. No automatic retry occurs.
    pub async fn cancel_order(
        &self,
        request: &CancelOrderRequest,
    ) -> Result<OrderAcknowledgment, OrderMutationError> {
        self.mutate_order(
            OrderMutation::Cancel,
            &request.account_id,
            &request.client_order_id,
            request,
            AdmissionClass::Exit,
        )
        .await
    }

    async fn mutate_order<T: Serialize + ?Sized>(
        &self,
        mutation: OrderMutation,
        account_id: &AccountId,
        client_order_id: &ClientOrderId,
        request: &T,
        admission: AdmissionClass,
    ) -> Result<OrderAcknowledgment, OrderMutationError> {
        let route = match mutation {
            OrderMutation::Place => MutationRoute {
                operation: PLACE,
                path: "/trading/orders/place",
                version: VERSION,
                extra_headers: &[("category", "US_EQUITY")],
            },
            OrderMutation::Replace => MutationRoute {
                operation: REPLACE,
                path: "/trading/orders/replace",
                version: VERSION,
                extra_headers: &[],
            },
            OrderMutation::Cancel => MutationRoute {
                operation: CANCEL,
                path: "/trading/orders/cancel",
                version: VERSION,
                extra_headers: &[],
            },
        };
        let body = wire::encode(route.operation, request).map_err(|source| {
            OrderMutationError::new(
                mutation,
                account_id,
                client_order_id,
                OrderAcknowledgmentEvidence::default(),
                source,
            )
        })?;
        let mut evidence = OrderAcknowledgmentEvidence::default();
        let result = match self.trading_mutation_post(route, admission, body).await {
            Ok(response) => {
                if response.status() != 200 {
                    evidence = observe_ack(response.body());
                }
                response.decode(|operation, body| {
                    decode_ack(operation, body, client_order_id, &mut evidence)
                })
            }
            Err(source) => Err(source),
        };
        result.map_err(|source| {
            OrderMutationError::new(mutation, account_id, client_order_id, evidence, source)
        })
    }

    /// Reads one history page with provider defaults or exact caller-specified
    /// UTC millisecond bounds and cursor. Ordering and absence are preserved.
    ///
    /// # Errors
    ///
    /// Returns a typed authentication, rate-admission, transport, venue, or
    /// decode failure. Inconsistent normal-order identity evidence is invalid.
    pub async fn order_history(&self, request: &OrderHistoryRequest) -> Result<OrderPage, Error> {
        let mut query = account_query(&request.account_id);
        if let Some(start) = &request.start_time {
            parameter(&mut query, "start_time", start);
        }
        if let Some(end) = &request.end_time {
            parameter(&mut query, "end_time", end);
        }
        if let Some(key) = &request.pagination_key {
            parameter(&mut query, "pagination_key", key.as_str());
        }
        self.trading_get(
            HISTORY,
            "/trading/orders/historical-orders/list",
            VERSION,
            RateLimitKind::OrderQuery,
            &query,
            decode_page,
        )
        .await
    }

    /// Reads one open-orders page for the explicit account, preserving order
    /// statuses and the opaque next-page cursor.
    ///
    /// # Errors
    ///
    /// Returns a typed authentication, rate-admission, transport, venue, or
    /// decode failure. Inconsistent normal-order identity evidence is invalid.
    pub async fn open_orders(&self, request: &OpenOrdersRequest) -> Result<OrderPage, Error> {
        let mut query = account_query(&request.account_id);
        if let Some(key) = &request.pagination_key {
            parameter(&mut query, "pagination_key", key.as_str());
        }
        self.trading_get(
            OPEN,
            "/trading/orders/open-orders/list",
            VERSION,
            RateLimitKind::OrderQuery,
            &query,
            decode_page,
        )
        .await
    }

    /// Reads a specific order using the original client order identity rather
    /// than an inferred venue order ID. Unlike listings, the detail route
    /// requires total quantity and order sizing method.
    ///
    /// # Errors
    ///
    /// Returns a typed authentication, rate-admission, transport, venue, or
    /// decode failure. Both returned identities must match the requested ID.
    pub async fn order_detail(
        &self,
        account: &AccountId,
        client_order_id: &ClientOrderId,
    ) -> Result<OrderGroup<DetailedOrder>, Error> {
        let mut query = account_query(account);
        parameter(&mut query, "client_order_id", client_order_id.as_str());
        self.trading_get(
            DETAIL,
            "/trading/orders/get",
            VERSION,
            RateLimitKind::OrderQuery,
            &query,
            |operation, body| {
                let wire::Object(wire): wire::Object<GroupWire<DetailedOrder>> =
                    wire::decode(operation, body)?;
                if &wire.client_order_id != client_order_id {
                    return Err(decode_failure(
                        operation,
                        DecodeFailure::InvalidField("client_order_id"),
                    ));
                }
                checked_group(operation, wire, |order| &order.details)
            },
        )
        .await
    }
}
