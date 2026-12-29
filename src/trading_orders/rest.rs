// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Native single-order HTTP contract bindings.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{
    Client, DecodeFailure, Error, RateLimitKind, Region, ValidationError,
    client::{AdmissionClass, MutationRoute},
    core::wire,
    market_data::StockSymbol,
    trading_account::{AccountId, AccountTaxType},
};

use super::{
    CancelOrderRequest, ClientOrderId, ComboOrderId, DetailedOrder, EntrustType,
    JapanTradeCurrency, ListedComboType, ListedOrder, NewOrder, NewOrderRequest, OpenOrdersRequest,
    OrderAcknowledgment, OrderAcknowledgmentEvidence, OrderAdmission, OrderCashAmount,
    OrderComboType, OrderDetails, OrderEvidenceCode, OrderExecutionPage, OrderExecutionsRequest,
    OrderGroup, OrderHistoryRequest, OrderMutation, OrderMutationError, OrderPage, OrderPageEntry,
    OrderPaginationKey, OrderPrice, OrderQuantity, OrderSide, OrderTradingSession, OrderType,
    OutsideScopeOrder, OutsideScopeOrderGroup, OutsideScopeReason, PreviewEstimate,
    ReplaceOrderRequest, TimeInForce, TradeId,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    account_tax_type: Option<AccountTaxType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trade_currency: Option<JapanTradeCurrency>,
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
            account_tax_type: order.japan.map(|settings| settings.account_tax_type),
            trade_currency: order.japan.and_then(|settings| settings.trade_currency),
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
    client_order_id: Option<ClientOrderId>,
    combo_order_id: Option<ComboOrderId>,
    combo_type: OrderComboType,
    orders: Vec<wire::Object<T>>,
}

fn code_is(value: Option<&OrderEvidenceCode>, codes: &[&str]) -> bool {
    value.is_some_and(|value| codes.contains(&value.expose_sensitive_text()))
}

fn outside_scope_reason(order: &OutsideScopeOrder) -> Option<OutsideScopeReason> {
    // Only positively identified, documented outside-scope products/features
    // bypass strict equity decoding. Unknown or malformed discriminators do not.
    if code_is(
        order.instrument_type.as_ref(),
        &["OPTION", "FUTURES", "CRYPTO", "EVENT"],
    ) {
        return Some(OutsideScopeReason::InstrumentType);
    }
    if code_is(order.market.as_ref(), &["HK", "CN", "JP"]) {
        return Some(OutsideScopeReason::Market);
    }
    if code_is(
        order.category.as_ref(),
        &["HK_STOCK", "CN_STOCK", "JP_STOCK", "US_OPTION"],
    ) {
        return Some(OutsideScopeReason::Category);
    }
    if code_is(
        order.order_type.as_ref(),
        &[
            "TRAILING_STOP_LOSS",
            "MARKET_ON_OPEN",
            "MARKET_ON_CLOSE",
            "LIMIT_ON_OPEN",
            "ENHANCED_LIMIT",
            "AT_AUCTION",
            "AT_AUCTION_LIMIT",
            "TRAILING_STOP_LOSS_LIMIT",
            "TOUCH_MKT",
            "TOUCH_LMT",
            "ODD_LOT_LIMIT",
        ],
    ) {
        return Some(OutsideScopeReason::OrderType);
    }
    if code_is(order.algo_type.as_ref(), &["TWAP", "VWAP", "POV"]) {
        return Some(OutsideScopeReason::Algorithm);
    }
    if code_is(
        order.option_strategy.as_ref(),
        &[
            "COVERED_STOCK",
            "STRADDLE",
            "STRANGLE",
            "VERTICAL",
            "CALENDAR",
            "BUTTERFLY",
            "CONDOR",
            "COLLAR_WITH_STOCK",
            "IRON_BUTTERFLY",
            "IRON_CONDOR",
            "DIAGONAL",
            "RATIO",
        ],
    ) {
        return Some(OutsideScopeReason::OptionStrategy);
    }
    None
}

fn validate_equity_discriminators(
    operation: &'static str,
    details: &OrderDetails,
) -> Result<(), Error> {
    for (field, evidence, allowed) in [
        ("market", details.market.as_ref(), &["US"][..]),
        (
            "category",
            details.category.as_ref(),
            &["US_STOCK", "US_ETF"][..],
        ),
        (
            "option_strategy",
            details.option_strategy.as_ref(),
            &["SINGLE"][..],
        ),
        ("algo_type", details.algo_type.as_ref(), &[][..]),
    ] {
        if evidence.is_some() && !code_is(evidence, allowed) {
            return Err(decode_failure(
                operation,
                DecodeFailure::InvalidField(field),
            ));
        }
    }
    Ok(())
}

fn decode_failure(operation: &'static str, failure: DecodeFailure) -> Error {
    Error::Decode { operation, failure }
}

fn unsupported(region: Region, capability: &'static str) -> Error {
    Error::Validation(ValidationError::UnsupportedRegionalCapability { region, capability })
}

fn validate_new_order(region: Region, order: &NewOrder) -> Result<(), Error> {
    if matches!(region, Region::Th | Region::Uk | Region::Eu) && order.side == OrderSide::Short {
        return Err(unsupported(region, "short US equity orders"));
    }
    if !matches!(order.time_in_force, TimeInForce::Day | TimeInForce::Gtc) {
        return Err(unsupported(
            region,
            "US equity order duration outside DAY or GTC",
        ));
    }
    let session = order.support_trading_session;
    // These product overviews explicitly mark extended hours unavailable,
    // despite their generated order route enums listing broader sessions.
    if matches!(region, Region::Br | Region::Mx | Region::My | Region::Uk)
        && session != OrderTradingSession::Core
    {
        return Err(unsupported(region, "non-core US equity orders"));
    }
    if region == Region::Eu
        && matches!(
            session,
            OrderTradingSession::Night | OrderTradingSession::AllDay
        )
    {
        return Err(unsupported(region, "overnight US equity orders"));
    }
    if matches!(
        session,
        OrderTradingSession::LegacyYes | OrderTradingSession::LegacyNo
    ) {
        return Err(unsupported(region, "legacy US equity order session"));
    }
    match (region, order.japan) {
        (Region::Jp, None) => Err(unsupported(
            region,
            "Japan US equity orders without explicit account_tax_type",
        )),
        (Region::Jp, Some(settings))
            if settings.trade_currency.is_some() && order.side != OrderSide::Buy =>
        {
            Err(unsupported(
                region,
                "Japan trade_currency outside cash-account purchases",
            ))
        }
        (Region::Jp, Some(_)) | (_, None) => Ok(()),
        (_, Some(_)) => Err(unsupported(
            region,
            "Japan-specific US equity order settings",
        )),
    }
}

fn checked_group<T>(
    operation: &'static str,
    region: Region,
    listing: bool,
    wire: GroupWire<T>,
    order_details: impl FnOnce(&T) -> &OrderDetails,
) -> Result<OrderGroup<T>, Error> {
    let [wire::Object(order)]: [wire::Object<T>; 1] = wire
        .orders
        .try_into()
        .map_err(|_| decode_failure(operation, DecodeFailure::InvalidField("orders")))?;
    let details = order_details(&order);
    validate_equity_discriminators(operation, details)?;
    if region != Region::Us && wire.client_order_id.is_none() {
        return Err(decode_failure(
            operation,
            DecodeFailure::MissingField("client_order_id"),
        ));
    }
    if wire
        .client_order_id
        .as_ref()
        .is_some_and(|id| id != &details.client_order_id)
    {
        return Err(decode_failure(
            operation,
            DecodeFailure::InvalidField("client_order_id"),
        ));
    }
    if matches!(region, Region::Us | Region::Hk | Region::Jp) {
        if details.place_time_at.is_none() {
            return Err(decode_failure(
                operation,
                DecodeFailure::MissingField("place_time_at"),
            ));
        }
    } else if details.place_time.is_none() {
        return Err(decode_failure(
            operation,
            DecodeFailure::MissingField("place_time"),
        ));
    }
    if details
        .place_time
        .zip(details.place_time_at)
        .is_some_and(|(before, after)| before != after)
    {
        return Err(decode_failure(
            operation,
            DecodeFailure::InvalidField("place_time_at"),
        ));
    }
    if details
        .filled_time
        .zip(details.filled_time_at)
        .is_some_and(|(before, after)| before != after)
    {
        return Err(decode_failure(
            operation,
            DecodeFailure::InvalidField("filled_time_at"),
        ));
    }
    if region == Region::Jp {
        if details.account_tax_type.is_none() {
            return Err(decode_failure(
                operation,
                DecodeFailure::MissingField("account_tax_type"),
            ));
        }
        if listing && details.support_trading_session.is_none() {
            return Err(decode_failure(
                operation,
                DecodeFailure::MissingField("support_trading_session"),
            ));
        }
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
        combo_order_id: wire.combo_order_id,
        combo_type: wire.combo_type,
        order,
    })
}

#[derive(Deserialize)]
struct ListingGroupWire<'a> {
    client_order_id: Option<ClientOrderId>,
    combo_order_id: Option<ComboOrderId>,
    combo_type: ListedComboType,
    #[serde(borrow)]
    orders: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
struct PageWire<'a> {
    #[serde(borrow)]
    data: Vec<wire::Object<ListingGroupWire<'a>>>,
    pagination_key: Option<OrderPaginationKey>,
}

#[derive(Deserialize)]
struct TradeIdWire<'a> {
    #[serde(borrow)]
    trade_id: Option<&'a RawValue>,
}

fn validate_trade_id(operation: &'static str, row: &[u8]) -> Result<(), Error> {
    let identity: TradeIdWire<'_> = wire::decode_object(operation, row)?;
    if let Some(trade_id) = identity.trade_id {
        serde_json::from_str::<TradeId>(trade_id.get())
            .map_err(|_| decode_failure(operation, DecodeFailure::InvalidField("trade_id")))?;
    }
    Ok(())
}

fn decode_listing_group(
    operation: &'static str,
    region: Region,
    group: ListingGroupWire<'_>,
) -> Result<OrderPageEntry, Error> {
    if group.combo_type == ListedComboType::Normal && group.orders.len() != 1 {
        return Err(decode_failure(
            operation,
            DecodeFailure::InvalidField("orders"),
        ));
    }
    let orders: Vec<OutsideScopeOrder> = group
        .orders
        .iter()
        .map(|row| wire::decode_object(operation, row.get().as_bytes()))
        .collect::<Result<_, _>>()?;
    let reason = if group.combo_type == ListedComboType::Normal {
        orders.first().and_then(outside_scope_reason)
    } else {
        Some(OutsideScopeReason::Combination)
    };
    if let Some(reason) = reason {
        return Ok(OrderPageEntry::OutsideScope(OutsideScopeOrderGroup {
            reason,
            combo_type: group.combo_type,
            client_order_id: group.client_order_id,
            combo_order_id: group.combo_order_id,
            orders,
        }));
    }

    // Borrow raw rows only from the zeroizing transport response; never store
    // or expose them. An in-scope row must still satisfy every strict field.
    let orders = group
        .orders
        .into_iter()
        .map(|row| {
            let body = row.get().as_bytes();
            if region == Region::Jp {
                validate_trade_id(operation, body)?;
            }
            wire::decode::<wire::Object<ListedOrder>>(operation, body)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let checked = checked_group(
        operation,
        region,
        true,
        GroupWire {
            client_order_id: group.client_order_id,
            combo_order_id: group.combo_order_id,
            combo_type: OrderComboType::Normal,
            orders,
        },
        |order| &order.details,
    )?;
    if region == Region::Us {
        if checked.order.entrust_type.is_none() {
            return Err(decode_failure(
                operation,
                DecodeFailure::MissingField("entrust_type"),
            ));
        }
        if checked.order.total_quantity.is_none() {
            return Err(decode_failure(
                operation,
                DecodeFailure::MissingField("total_quantity"),
            ));
        }
    }
    Ok(OrderPageEntry::Equity(Box::new(checked)))
}

fn decode_page(operation: &'static str, body: &[u8], region: Region) -> Result<OrderPage, Error> {
    let wire::Object(wire): wire::Object<PageWire<'_>> = wire::decode(operation, body)?;
    let data = wire
        .data
        .into_iter()
        .map(|wire::Object(group)| decode_listing_group(operation, region, group))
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
        validate_new_order(
            self.endpoints().region().unwrap_or(Region::Au),
            &request.order,
        )?;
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
        self.place_order_if(request, admission, || true).await
    }

    /// Like [`Self::place_order`], with a final, synchronous permission check.
    ///
    /// The client calls `guard` at most once, after rate admission and connection
    /// setup. Return promptly without blocking. Returning `false` prevents the
    /// request and refunds admission. Returning `true` authorizes one attempt
    /// with no further await before dispatch. Dropping the future after that
    /// point cannot recall a sent request.
    ///
    /// # Errors
    ///
    /// Refusal yields [`Error::OrderGuardRefused`] with
    /// [`OrderDisposition::Unsent`](super::OrderDisposition::Unsent).
    /// All other failures follow [`Self::place_order`], including a possible
    /// admission refusal at commit even after the guard allows the attempt.
    pub async fn place_order_if(
        &self,
        request: &NewOrderRequest,
        admission: OrderAdmission,
        guard: impl FnOnce() -> bool + Send,
    ) -> Result<OrderAcknowledgment, OrderMutationError> {
        validate_new_order(
            self.endpoints().region().unwrap_or(Region::Au),
            &request.order,
        )
        .map_err(|source| {
            OrderMutationError::new(
                OrderMutation::Place,
                &request.account_id,
                &request.order.client_order_id,
                OrderAcknowledgmentEvidence::default(),
                source,
            )
        })?;
        self.mutate_order(
            OrderMutation::Place,
            &request.account_id,
            &request.order.client_order_id,
            &NewOrderBody::from(request),
            admission.into(),
            guard,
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
        self.replace_order_if(request, admission, || true).await
    }

    /// Like [`Self::replace_order`], with a final, synchronous permission check.
    ///
    /// The client calls `guard` at most once, after rate admission and connection
    /// setup. Return promptly without blocking. Returning `false` prevents the
    /// request and refunds admission. Returning `true` authorizes one attempt
    /// with no further await before dispatch. Dropping the future after that
    /// point cannot recall a sent request.
    ///
    /// # Errors
    ///
    /// Refusal yields [`Error::OrderGuardRefused`] with
    /// [`OrderDisposition::Unsent`](super::OrderDisposition::Unsent).
    /// All other failures follow [`Self::replace_order`], including a possible
    /// admission refusal at commit even after the guard allows the attempt.
    pub async fn replace_order_if(
        &self,
        request: &ReplaceOrderRequest,
        admission: OrderAdmission,
        guard: impl FnOnce() -> bool + Send,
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
            guard,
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
            || true,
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
        guard: impl FnOnce() -> bool + Send,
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
        let result = match self
            .trading_mutation_post(route, admission, body, guard)
            .await
        {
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
        let region = self.endpoints().region().unwrap_or(Region::Au);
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
            |operation, body| decode_page(operation, body, region),
        )
        .await
    }

    /// Reads one page of Hong Kong order execution reports in provider order.
    /// Each page uses the shared order query budget. The caller supplies the
    /// previous page's cursor and retains the original account and filters.
    /// Dropping the future abandons the read without advancing any client state.
    ///
    /// # Errors
    /// Refuses other deployments before admission. Returns typed authentication,
    /// transport, venue, rate or decoding errors, including mismatched filters.
    pub async fn order_executions(
        &self,
        request: &OrderExecutionsRequest,
    ) -> Result<OrderExecutionPage, Error> {
        let region = self.endpoints().region().unwrap_or(Region::Au);
        if region != Region::Hk {
            return Err(unsupported(region, "order executions"));
        }
        let mut query = account_query(&request.account_id);
        if let Some(id) = &request.client_order_id {
            parameter(&mut query, "client_order_id", id.as_str());
        }
        if let Some((start, end)) = request.dates {
            parameter(&mut query, "start_date", &start.to_string());
            parameter(&mut query, "end_date", &end.to_string());
        }
        if let Some(key) = &request.pagination_key {
            parameter(&mut query, "pagination_key", key.as_str());
        }
        self.trading_get(
            "order_executions",
            "/trading/orders/executions/list",
            VERSION,
            RateLimitKind::OrderQuery,
            &query,
            |operation, body| request.decode(operation, body),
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
        let region = self.endpoints().region().unwrap_or(Region::Au);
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
            |operation, body| decode_page(operation, body, region),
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
        let region = self.endpoints().region().unwrap_or(Region::Au);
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
                let group = checked_group(operation, region, false, wire, |order| &order.details)?;
                if &group.order.details.client_order_id != client_order_id {
                    return Err(decode_failure(
                        operation,
                        DecodeFailure::InvalidField("client_order_id"),
                    ));
                }
                Ok(group)
            },
        )
        .await
    }
}
