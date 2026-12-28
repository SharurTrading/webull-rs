// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! AU order REST contracts against synthetic loopback fixtures only.

use httpmock::prelude::*;
use serde_json::json;
use std::{str::FromStr, time::Duration};
use webull_client::{
    Client, Credentials, Decimal, Endpoints, Environment, Error, RateLimitKind, Region, Timestamp,
    TransportFailure, ValidationError,
    market_data::StockSymbol,
    trading_account::{AccountId, AccountTaxType},
    trading_orders::{
        CancelOrderRequest, ClientOrderId, JapanEquitySettings, JapanTradeCurrency,
        ListedComboType, ListedOrder, NewOrder, NewOrderRequest, OpenOrdersRequest, OrderAdmission,
        OrderCashAmount, OrderDisposition, OrderGroup, OrderHistoryRequest, OrderKind,
        OrderPageEntry, OrderPrice, OrderQuantity, OrderSide, OrderSize, OrderStatus,
        OrderTradingSession, OutsideScopeOrderGroup, OutsideScopeReason, ReplaceOrderRequest,
        TimeInForce, TradeId,
    },
};

fn equity_entry(entry: &OrderPageEntry) -> &OrderGroup<ListedOrder> {
    let OrderPageEntry::Equity(group) = entry else {
        panic!("expected supported equity entry");
    };
    group
}

fn outside_entry(entry: &OrderPageEntry) -> &OutsideScopeOrderGroup {
    let OrderPageEntry::OutsideScope(group) = entry else {
        panic!("expected positively identified outside-scope evidence");
    };
    group
}

fn decimal(value: &str) -> Decimal {
    Decimal::from_str(value).unwrap_or_else(|error| panic!("fixture amount: {error}"))
}
fn account() -> AccountId {
    AccountId::new("fixture-account").unwrap_or_else(|error| panic!("fixture account: {error}"))
}
fn id() -> ClientOrderId {
    ClientOrderId::new("fixture-order-01").unwrap_or_else(|error| panic!("fixture order: {error}"))
}
fn symbol() -> StockSymbol {
    StockSymbol::new("AAPL").unwrap_or_else(|error| panic!("fixture symbol: {error}"))
}
fn price(value: &str) -> OrderPrice {
    OrderPrice::new(decimal(value)).unwrap_or_else(|error| panic!("fixture price: {error}"))
}
fn quantity(value: &str) -> OrderQuantity {
    OrderQuantity::new(decimal(value)).unwrap_or_else(|error| panic!("fixture quantity: {error}"))
}
fn new_order() -> NewOrderRequest {
    NewOrderRequest::new(
        account(),
        NewOrder::new(
            id(),
            symbol(),
            OrderSide::Buy,
            OrderKind::Limit {
                limit_price: price("101.125"),
            },
            OrderSize::Quantity(quantity("0.125")),
            OrderTradingSession::Core,
            TimeInForce::Day,
        ),
    )
}
fn request_body() -> serde_json::Value {
    json!({"account_id":"fixture-account","new_orders":[{"combo_type":"NORMAL","client_order_id":"fixture-order-01","instrument_type":"EQUITY","market":"US","symbol":"AAPL","order_type":"LIMIT","entrust_type":"QTY","support_trading_session":"CORE","time_in_force":"DAY","side":"BUY","quantity":"0.125","limit_price":"101.125"}]})
}
fn client(server: &MockServer) -> Client {
    client_with_region(server, None)
}
fn client_with_region(server: &MockServer, region: Option<Region>) -> Client {
    Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials: {error}")),
        region
            .map_or_else(
                || Endpoints::custom(&server.base_url()),
                |region| {
                    Endpoints::custom_for_region(
                        region,
                        Environment::Production,
                        &server.base_url(),
                    )
                },
            )
            .unwrap_or_else(|error| panic!("fixture endpoints: {error}")),
    )
    .rate_limits(
        webull_client::RateLimitConfig::default()
            .with_order_preview(
                webull_client::RateLimit::new(100, Duration::from_secs(1))
                    .unwrap_or_else(|error| panic!("preview fixture limit: {error}")),
            )
            .with_order_query(
                webull_client::RateLimit::new(100, Duration::from_secs(1))
                    .unwrap_or_else(|error| panic!("query fixture limit: {error}")),
            ),
    )
    .build()
    .unwrap_or_else(|error| panic!("client: {error}"))
}
async fn authenticate(server: &MockServer, client: &Client) {
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled":false}));
        })
        .await;
    client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture auth: {error}"));
    config.assert_async().await;
}

#[tokio::test]
async fn preview_and_place_send_exact_validated_normal_order() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let preview = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/trading/orders/preview")
                .header("x-version", "v3")
                .json_body(request_body());
            then.status(200).json_body(
                json!({"estimated_cost":"12.640625","estimated_transaction_fee":"0.00001"}),
            );
        })
        .await;
    let result = client
        .preview_order(&new_order())
        .await
        .unwrap_or_else(|error| panic!("preview: {error}"));
    assert_eq!(result.estimated_cost, decimal("12.640625"));
    assert_eq!(result.estimated_transaction_fee, decimal("0.00001"));
    preview.assert_async().await;
    let place = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/trading/orders/place")
                .header("category", "US_EQUITY")
                .header("x-version", "v3")
                .header("x-signature-algorithm", "HMAC-SHA256")
                .header_exists("x-signature")
                .json_body(request_body());
            then.status(200).json_body(
                json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
            );
        })
        .await;
    let ack = client
        .place_order(&new_order(), OrderAdmission::Ordinary)
        .await
        .unwrap_or_else(|error| panic!("place: {error}"));
    assert_eq!(ack.client_order_id, id());
    assert_eq!(ack.order_id.as_str(), "venue-order-1");
    place.assert_async().await;
}

#[tokio::test]
async fn replace_and_cancel_preserve_identity_and_send_only_selected_changes() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let replace=server.mock_async(|when,then|{when.method(POST).path("/trading/orders/replace").json_body(json!({"account_id":"fixture-account","modify_orders":[{"client_order_id":"fixture-order-01","quantity":"0.25","limit_price":"102.01"}]}));then.status(200).json_body(json!({"client_order_id":"fixture-order-01","order_id":"venue-order-2"}));}).await;
    let request = ReplaceOrderRequest::builder(account(), id())
        .quantity(quantity("0.25"))
        .limit_price(price("102.01"))
        .build()
        .unwrap_or_else(|error| panic!("replace fixture: {error}"));
    let ack = client
        .replace_order(&request, OrderAdmission::Ordinary)
        .await
        .unwrap_or_else(|error| panic!("replace: {error}"));
    assert_eq!(ack.order_id.as_str(), "venue-order-2");
    replace.assert_async().await;
    let cancel = server
        .mock_async(|when, then| {
            when.method(POST).path("/trading/orders/cancel").json_body(
                json!({"account_id":"fixture-account","client_order_id":"fixture-order-01"}),
            );
            then.status(200).json_body(
                json!({"client_order_id":"fixture-order-01","order_id":"venue-order-2"}),
            );
        })
        .await;
    let ack = client
        .cancel_order(&CancelOrderRequest::new(account(), id()))
        .await
        .unwrap_or_else(|error| panic!("cancel: {error}"));
    assert_eq!(ack.order_id.as_str(), "venue-order-2");
    cancel.assert_async().await;
}

fn order_row() -> serde_json::Value {
    json!({"client_order_id":"fixture-order-01","combo_type":"NORMAL","orders":[{"client_order_id":"fixture-order-01","order_id":"venue-order-1","symbol":"AAPL","side":"BUY","status":"PARTIAL_FILLED","order_type":"LIMIT","instrument_type":"EQUITY","support_trading_session":"CORE","time_in_force":"DAY","filled_quantity":"0.25","filled_price":"101.125","limit_price":"101.125","place_time":"2025-11-11T05:44:35.385Z"}]})
}

#[test]
fn au_canceled_detail_keeps_sizing_and_cumulative_execution() {
    use webull_client::trading_orders::{DetailedOrder, EntrustType};

    for (code, expected) in [
        ("QTY", EntrustType::Quantity),
        ("AMOUNT", EntrustType::Amount),
    ] {
        let mut group = order_row();
        let row = &mut group["orders"][0];
        row["status"] = json!("CANCELED");
        row["entrust_type"] = json!(code);
        row["total_quantity"] = json!("1");
        let detail: DetailedOrder = serde_json::from_value(row.clone()).expect("AU detail");
        assert_eq!(detail.details.status, OrderStatus::Canceled);
        assert_eq!(detail.entrust_type, expected);
        assert_eq!(detail.details.filled_quantity, Some(decimal("0.25")));
    }
}

#[test]
fn documented_us_order_time_at_and_cancelled_status_decode() {
    let mut group = order_row();
    let row = group["orders"][0].as_object_mut().expect("fixture row");
    row.remove("place_time");
    row.insert(
        "place_time_at".to_owned(),
        json!("2025-11-11T05:44:35.385Z"),
    );
    row.insert("status".to_owned(), json!("CANCELLED"));
    row.insert("total_quantity".to_owned(), json!("1"));
    row.insert("entrust_type".to_owned(), json!("QTY"));
    let result = serde_json::from_value::<webull_client::trading_orders::ListedOrder>(
        group["orders"][0].clone(),
    )
    .expect("documented US order record");
    assert_eq!(result.details.status.known_value(), Some("CANCELLED"));
}

#[test]
fn jp_history_execution_identity_requires_nonempty_redacted_provider_text() {
    let mut group = order_row();
    group["orders"][0]["trade_id"] = json!("execution-sensitive-id");
    let order = serde_json::from_value::<webull_client::trading_orders::ListedOrder>(
        group["orders"][0].clone(),
    )
    .expect("valid provider execution identity");
    assert_eq!(
        order.details.trade_id.as_ref().map(TradeId::as_str),
        Some("execution-sensitive-id")
    );
    assert!(!format!("{order:?}").contains("execution-sensitive-id"));
    group["orders"][0]["trade_id"] = json!("");
    assert!(
        serde_json::from_value::<webull_client::trading_orders::ListedOrder>(
            group["orders"][0].clone()
        )
        .is_err()
    );
}

#[tokio::test]
async fn listing_rejects_malformed_supported_discriminators_and_execution_ids() {
    for (region, field, invalid) in [
        (Region::Hk, "market", "unknown-market"),
        (Region::Jp, "trade_id", ""),
    ] {
        let server = MockServer::start_async().await;
        let client = client_with_region(&server, Some(region));
        authenticate(&server, &client).await;
        let mut group = order_row();
        let row = group["orders"][0].as_object_mut().expect("fixture row");
        row.remove("place_time");
        row.insert(
            "place_time_at".to_owned(),
            json!("2025-11-11T05:44:35.385Z"),
        );
        row.insert("account_tax_type".to_owned(), json!("GENERAL"));
        row.insert("market".to_owned(), json!("US"));
        row.insert(field.to_owned(), json!(invalid));
        let response = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/orders/historical-orders/list");
                then.json_body(json!({"data":[group.clone()]}));
            })
            .await;
        let request = OrderHistoryRequest::builder(account())
            .build()
            .expect("fixture history");
        let error = client
            .order_history(&request)
            .await
            .expect_err("invalid supported evidence");
        assert!(matches!(
            error,
            Error::HttpDecode { source, .. } if matches!(*source,
                Error::Decode { failure: webull_client::DecodeFailure::InvalidField(actual), .. }
                if actual == field
            )
        ));
        response.assert_async().await;
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one ordered mixed-page fixture verifies group, nested identities, scope discriminators and cursor for both listing routes"
)]
async fn mixed_regional_order_pages_retain_equity_prefix_suffix_and_cursor() {
    let server = MockServer::start_async().await;
    let client = client_with_region(&server, Some(Region::Hk));
    authenticate(&server, &client).await;
    let mut first = order_row();
    let row = first["orders"][0].as_object_mut().expect("fixture equity");
    row.remove("place_time");
    row.insert(
        "place_time_at".to_owned(),
        json!("2025-11-11T05:44:35.385Z"),
    );
    row.insert("market".to_owned(), json!("US"));
    let mut last = first.clone();
    last["client_order_id"] = json!("stock-suffix");
    last["orders"][0]["client_order_id"] = json!("stock-suffix");
    last["orders"][0]["order_id"] = json!("venue-stock-suffix");
    let body = json!({
        "data": [
            first,
            {"client_order_id":"oco-parent","combo_order_id":"combo-venue","combo_type":"OCO","orders":[
                {"client_order_id":"oco-leg-a","order_id":"oco-venue-a","instrument_type":"EQUITY","order_type":"LIMIT","market":"US"},
                {"client_order_id":"oco-leg-b","order_id":"oco-venue-b","instrument_type":"EQUITY","order_type":"STOP_LOSS","market":"US"}
            ]},
            {"client_order_id":"option-client","combo_type":"NORMAL","orders":[
                {"client_order_id":"option-client","order_id":"option-venue","instrument_type":"OPTION","order_type":"LIMIT","category":"US_OPTION"}
            ]},
            {"client_order_id":"local-client","combo_type":"NORMAL","orders":[
                {"client_order_id":"local-client","order_id":"local-venue","instrument_type":"EQUITY","order_type":"LIMIT","market":"HK","category":"HK_STOCK"}
            ]},
            last
        ],
        "pagination_key":"next-page+/="
    });
    let history = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/orders/historical-orders/list");
            then.json_body(body.clone());
        })
        .await;
    let open = server
        .mock_async(|when, then| {
            when.method(GET).path("/trading/orders/open-orders/list");
            then.json_body(body.clone());
        })
        .await;
    let history_request = OrderHistoryRequest::builder(account())
        .build()
        .expect("history request");
    let historical = client
        .order_history(&history_request)
        .await
        .expect("mixed history page");
    let open_result = client
        .open_orders(&OpenOrdersRequest::new(account()))
        .await
        .expect("mixed open page");
    for page in [&historical, &open_result] {
        assert_eq!(page.data.len(), 5);
        assert_eq!(
            page.pagination_key
                .as_ref()
                .map(webull_client::trading_orders::OrderPaginationKey::as_str),
            Some("next-page+/=")
        );
        assert_eq!(
            equity_entry(&page.data[0]).order.details.client_order_id,
            id()
        );
        assert_eq!(
            equity_entry(&page.data[4])
                .order
                .details
                .client_order_id
                .as_str(),
            "stock-suffix"
        );
        let oco = outside_entry(&page.data[1]);
        assert_eq!(oco.reason, OutsideScopeReason::Combination);
        assert_eq!(oco.combo_type, ListedComboType::Oco);
        assert_eq!(
            oco.client_order_id.as_ref().expect("group id").as_str(),
            "oco-parent"
        );
        assert_eq!(
            oco.combo_order_id
                .as_ref()
                .expect("venue combo id")
                .as_str(),
            "combo-venue"
        );
        assert_eq!(oco.orders.len(), 2);
        assert_eq!(
            oco.orders[0]
                .client_order_id
                .as_ref()
                .expect("leg id")
                .as_str(),
            "oco-leg-a"
        );
        assert_eq!(
            oco.orders[1]
                .order_id
                .as_ref()
                .expect("venue leg id")
                .as_str(),
            "oco-venue-b"
        );
        let option = outside_entry(&page.data[2]);
        assert_eq!(option.reason, OutsideScopeReason::InstrumentType);
        assert_eq!(
            option.orders[0]
                .instrument_type
                .as_ref()
                .expect("type")
                .expose_sensitive_text(),
            "OPTION"
        );
        assert_eq!(
            option.orders[0]
                .order_id
                .as_ref()
                .expect("venue id")
                .as_str(),
            "option-venue"
        );
        let local = outside_entry(&page.data[3]);
        assert_eq!(local.reason, OutsideScopeReason::Market);
        assert_eq!(
            local.orders[0]
                .market
                .as_ref()
                .expect("market")
                .expose_sensitive_text(),
            "HK"
        );
        assert_eq!(
            local.orders[0]
                .category
                .as_ref()
                .expect("category")
                .expose_sensitive_text(),
            "HK_STOCK"
        );
        assert!(!format!("{page:?}").contains("oco-venue-a"));
    }
    history.assert_async().await;
    open.assert_async().await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "regional contract matrix exercises all seven routes, including response field provenance"
)]
async fn all_regions_share_equity_routes_with_documented_read_and_request_shapes() {
    for region in [
        Region::Au,
        Region::Us,
        Region::Hk,
        Region::Jp,
        Region::Sg,
        Region::Th,
        Region::My,
        Region::Uk,
        Region::Br,
        Region::Mx,
        Region::Za,
        Region::Eu,
    ] {
        let server = MockServer::start_async().await;
        let client = client_with_region(&server, Some(region));
        authenticate(&server, &client).await;
        let mut body = request_body();
        let mut order = new_order().order().clone();
        if region == Region::Jp {
            order = order.with_japan_settings(
                JapanEquitySettings::new(AccountTaxType::Specific)
                    .with_trade_currency(JapanTradeCurrency::Usd),
            );
            body["new_orders"][0]["account_tax_type"] = json!("SPECIFIC");
            body["new_orders"][0]["trade_currency"] = json!("USD");
        }
        let request = NewOrderRequest::new(account(), order);
        let preview = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/trading/orders/preview")
                    .json_body(body.clone());
                let mut response = json!({"estimated_cost":"100","estimated_transaction_fee":"1"});
                if region == Region::Hk {
                    response["estimated_transaction_fee_detail"] =
                        json!({"commission":{"actual_commission":"0.25"}});
                }
                then.json_body(response);
            })
            .await;
        let place = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/trading/orders/place")
                    .json_body(body.clone());
                then.json_body(
                    json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
                );
            })
            .await;
        let replace = server.mock_async(|when, then| {
            when.method(POST).path("/trading/orders/replace").json_body(json!({
                "account_id":"fixture-account","modify_orders":[{"client_order_id":"fixture-order-01","quantity":"2"}]}));
            then.json_body(json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}));
        }).await;
        let cancel = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/trading/orders/cancel")
                    .json_body(json!({
                "account_id":"fixture-account","client_order_id":"fixture-order-01"}));
                then.json_body(
                    json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
                );
            })
            .await;
        let mut row = order_row();
        if matches!(region, Region::Us | Region::Hk | Region::Jp) {
            let fields = row["orders"][0].as_object_mut().expect("fixture fields");
            fields.remove("place_time");
            fields.insert(
                "place_time_at".to_owned(),
                json!("2025-11-11T05:44:35.385Z"),
            );
            fields.insert(
                "filled_time_at".to_owned(),
                json!("2025-11-11T05:45:35.385Z"),
            );
        }
        if region == Region::Us {
            row.as_object_mut()
                .expect("fixture group")
                .remove("client_order_id");
            row["orders"][0]["entrust_type"] = json!("QTY");
            row["orders"][0]["total_quantity"] = json!("1");
        }
        if region == Region::Jp {
            row["orders"][0]["account_tax_type"] = json!("SPECIFIC");
        }
        if matches!(region, Region::Us | Region::Br | Region::Mx) {
            row["orders"][0]["status"] = json!("CANCELLED");
        }
        let history = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/orders/historical-orders/list")
                    .query_param("account_id", "fixture-account");
                then.json_body(json!({"data":[row.clone()]}));
            })
            .await;
        let open = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/orders/open-orders/list")
                    .query_param("account_id", "fixture-account");
                then.json_body(json!({"data":[row.clone()]}));
            })
            .await;
        let mut detail_body = row.clone();
        detail_body["orders"][0]["entrust_type"] = json!("QTY");
        detail_body["orders"][0]["total_quantity"] = json!("1");
        let detail = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/orders/get")
                    .query_param("account_id", "fixture-account")
                    .query_param("client_order_id", "fixture-order-01");
                then.json_body(detail_body.clone());
            })
            .await;
        let estimate = client
            .preview_order(&request)
            .await
            .expect("regional preview");
        assert_eq!(
            estimate.estimated_transaction_fee_detail.is_some(),
            region == Region::Hk
        );
        assert_eq!(
            client
                .place_order(&request, OrderAdmission::Ordinary)
                .await
                .expect("regional place")
                .client_order_id,
            id()
        );
        let replacement = ReplaceOrderRequest::builder(account(), id())
            .quantity(quantity("2"))
            .build()
            .expect("fixture replacement");
        client
            .replace_order(&replacement, OrderAdmission::Ordinary)
            .await
            .expect("regional replace");
        client
            .cancel_order(&CancelOrderRequest::new(account(), id()))
            .await
            .expect("regional cancel");
        let history_request = OrderHistoryRequest::builder(account())
            .build()
            .expect("fixture history");
        let historical = client
            .order_history(&history_request)
            .await
            .expect("regional history");
        let open_result = client
            .open_orders(&OpenOrdersRequest::new(account()))
            .await
            .expect("regional open orders");
        for row in [
            equity_entry(&historical.data[0]),
            equity_entry(&open_result.data[0]),
        ] {
            assert_eq!(row.client_order_id.is_some(), region != Region::Us);
            assert_eq!(row.order.details.client_order_id, id());
            assert_eq!(
                row.order.details.place_time_at.is_some(),
                matches!(region, Region::Us | Region::Hk | Region::Jp)
            );
            assert_eq!(
                row.order.details.place_time.is_some(),
                !matches!(region, Region::Us | Region::Hk | Region::Jp)
            );
            if matches!(region, Region::Us | Region::Br | Region::Mx) {
                assert_eq!(row.order.details.status, OrderStatus::Cancelled);
            }
            if region == Region::Jp {
                assert_eq!(
                    row.order.details.account_tax_type,
                    Some(AccountTaxType::Specific)
                );
            }
        }
        let read = client
            .order_detail(&account(), &id())
            .await
            .expect("regional detail");
        assert_eq!(read.order.total_quantity, decimal("1"));
        for mock in [preview, place, replace, cancel, history, open, detail] {
            mock.assert_async().await;
        }
    }
}

#[tokio::test]
async fn unsupported_regional_order_settings_are_unsent() {
    for (region, side, session) in [
        (Region::Th, OrderSide::Short, OrderTradingSession::Core),
        (Region::Uk, OrderSide::Short, OrderTradingSession::Core),
        (Region::Eu, OrderSide::Short, OrderTradingSession::Core),
        (Region::Uk, OrderSide::Buy, OrderTradingSession::All),
        (Region::Br, OrderSide::Buy, OrderTradingSession::All),
        (Region::Mx, OrderSide::Buy, OrderTradingSession::Night),
        (Region::My, OrderSide::Buy, OrderTradingSession::AllDay),
        (Region::Eu, OrderSide::Buy, OrderTradingSession::Night),
        (Region::Jp, OrderSide::Buy, OrderTradingSession::Core),
    ] {
        let server = MockServer::start_async().await;
        let client = client_with_region(&server, Some(region));
        authenticate(&server, &client).await;
        let request = NewOrderRequest::new(
            account(),
            NewOrder::new(
                id(),
                symbol(),
                side,
                OrderKind::Market,
                OrderSize::Quantity(quantity("1")),
                session,
                TimeInForce::Day,
            ),
        );
        let preview = server
            .mock_async(|when, then| {
                when.method(POST).path("/trading/orders/preview");
                then.status(500);
            })
            .await;
        let place = server
            .mock_async(|when, then| {
                when.method(POST).path("/trading/orders/place");
                then.status(500);
            })
            .await;
        assert!(matches!(client.preview_order(&request).await,
            Err(Error::Validation(ValidationError::UnsupportedRegionalCapability { region: actual, .. })) if actual == region));
        let error = client
            .place_order(&request, OrderAdmission::Ordinary)
            .await
            .expect_err("unsupported regional place");
        assert_eq!(error.disposition(), OrderDisposition::Unsent);
        assert!(
            matches!(error.source_error(), Error::Validation(ValidationError::UnsupportedRegionalCapability { region: actual, .. }) if *actual == region)
        );
        preview.assert_calls_async(0).await;
        place.assert_calls_async(0).await;
    }
}

#[tokio::test]
async fn history_open_and_detail_decode_distinct_required_fields() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let history = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/orders/historical-orders/list")
                .query_param("account_id", "fixture-account")
                .query_param("start_time", "2025-11-11T00:00:00.000Z");
            then.status(200)
                .json_body(json!({"data":[order_row()],"pagination_key":"cursor-fixture"}));
        })
        .await;
    let start = "2025-11-11T00:00:00Z"
        .parse::<Timestamp>()
        .unwrap_or_else(|error| panic!("time: {error}"));
    let history_request = OrderHistoryRequest::builder(account())
        .start_time(start)
        .build()
        .unwrap_or_else(|error| panic!("history request: {error}"));
    let page = client
        .order_history(&history_request)
        .await
        .unwrap_or_else(|error| panic!("history: {error}"));
    assert_eq!(
        equity_entry(&page.data[0]).order.details.status,
        OrderStatus::PartialFilled
    );
    assert_eq!(equity_entry(&page.data[0]).order.total_quantity, None);
    assert_eq!(
        page.pagination_key
            .as_ref()
            .map(webull_client::trading_orders::OrderPaginationKey::as_str),
        Some("cursor-fixture")
    );
    history.assert_async().await;
    let open = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/orders/open-orders/list")
                .query_param("account_id", "fixture-account")
                .query_param("pagination_key", "cursor-fixture");
            then.status(200).json_body(json!({"data":[order_row()]}));
        })
        .await;
    let request = OpenOrdersRequest::new(account()).with_pagination_key(
        page.pagination_key
            .unwrap_or_else(|| panic!("missing cursor")),
    );
    let page = client
        .open_orders(&request)
        .await
        .unwrap_or_else(|error| panic!("open: {error}"));
    assert_eq!(page.data.len(), 1);
    assert_eq!(page.pagination_key, None);
    open.assert_async().await;
    let mut detail_body = order_row();
    detail_body["orders"][0]["entrust_type"] = json!("QTY");
    detail_body["orders"][0]["total_quantity"] = json!("1.5");
    detail_body["orders"][0]["commission"] =
        json!({"actual_commission":"0.12","receivable_commission":"0.13"});
    detail_body["orders"][0]["fees"] =
        json!([{"type":"GST","actual_value":"0.012","receivable_value":"0.013"}]);
    let detail = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/orders/get")
                .query_param("account_id", "fixture-account")
                .query_param("client_order_id", "fixture-order-01");
            then.status(200).json_body(detail_body.clone());
        })
        .await;
    let response = client
        .order_detail(&account(), &id())
        .await
        .unwrap_or_else(|error| panic!("detail: {error}"));
    assert_eq!(response.order.total_quantity, decimal("1.5"));
    assert_eq!(
        response
            .order
            .commission
            .as_ref()
            .and_then(|commission| commission.actual_commission),
        Some(decimal("0.12"))
    );
    detail.assert_async().await;
}

#[tokio::test]
async fn unauthenticated_order_attempt_is_unsent() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    let unsent = client
        .place_order(&new_order(), OrderAdmission::Ordinary)
        .await
        .err()
        .unwrap_or_else(|| panic!("authentication required"));
    assert_eq!(unsent.disposition(), OrderDisposition::Unsent);
    assert_eq!(unsent.client_order_id(), &id());
}

#[tokio::test]
async fn mutation_error_distinguishes_rejection_partial_and_unknown() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    for (status, body, disposition) in [
        (
            401,
            json!({"error_code":"UNAUTHORIZED"}),
            OrderDisposition::Rejected,
        ),
        (
            417,
            json!({"error_code":"OPENAPI_NO_NIGHT_TRADING_TIME","message":"not supported"}),
            OrderDisposition::Rejected,
        ),
        (
            417,
            json!({"error_code":"FUTURE_CODE"}),
            OrderDisposition::Ambiguous,
        ),
        (
            500,
            json!({"error_code":"SYSTEM_ERROR"}),
            OrderDisposition::Ambiguous,
        ),
        (
            200,
            json!({"client_order_id":"fixture-order-01"}),
            OrderDisposition::PartialAcknowledgment,
        ),
        (
            200,
            json!({"client_order_id":"fixture-order-01","order_id":42}),
            OrderDisposition::PartialAcknowledgment,
        ),
        (
            200,
            json!({"client_order_id":false,"order_id":"venue-order-1"}),
            OrderDisposition::PartialAcknowledgment,
        ),
        (
            200,
            json!({"client_order_id":"fixture-order-01","error_code":42}),
            OrderDisposition::Ambiguous,
        ),
        (
            200,
            json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1","error_code":"FUTURE_CODE"}),
            OrderDisposition::Ambiguous,
        ),
        (
            202,
            json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
            OrderDisposition::Ambiguous,
        ),
        (
            200,
            json!({"client_order_id":"wrong-id","order_id":"venue-order-1"}),
            OrderDisposition::Ambiguous,
        ),
    ] {
        let place = server
            .mock_async(|when, then| {
                when.method(POST).path("/trading/orders/place");
                then.status(status)
                    .header("x-request-id", "fixture-request")
                    .json_body(body.clone());
            })
            .await;
        let error = client
            .place_order(&new_order(), OrderAdmission::Ordinary)
            .await
            .err()
            .unwrap_or_else(|| panic!("nonaccepting evidence"));
        assert_eq!(error.client_order_id(), &id());
        assert_eq!(error.disposition(), disposition);
        assert_eq!(error.source_error().request_id(), Some("fixture-request"));
        if status == 200 {
            assert_eq!(
                error
                    .evidence()
                    .client_order_id
                    .as_ref()
                    .map(ClientOrderId::as_str),
                body["client_order_id"].as_str()
            );
            assert_eq!(
                error
                    .evidence()
                    .order_id
                    .as_ref()
                    .map(webull_client::trading_orders::OrderId::as_str),
                body["order_id"].as_str()
            );
        }
        place.assert_async().await;
        place.delete_async().await;
    }
}

#[test]
fn order_request_domains_reject_invalid_identifiers_prices_and_empty_replace() {
    for invalid in [
        "",
        "space id",
        "bad/id",
        "abcdefghijklmnopqrstuvwxyz1234567",
    ] {
        assert!(ClientOrderId::new(invalid).is_err());
    }
    assert!(OrderPrice::new(Decimal::ZERO).is_err());
    assert!(OrderQuantity::new(decimal("-1")).is_err());
    let before = "2025-11-10T00:00:00Z"
        .parse::<Timestamp>()
        .unwrap_or_else(|error| panic!("time: {error}"));
    let after = "2025-11-11T00:00:00Z"
        .parse::<Timestamp>()
        .unwrap_or_else(|error| panic!("time: {error}"));
    let submillisecond = "2025-11-11T00:00:00.000001Z"
        .parse::<Timestamp>()
        .unwrap_or_else(|error| panic!("time: {error}"));
    assert!(
        OrderHistoryRequest::builder(account())
            .start_time(after)
            .end_time(before)
            .build()
            .is_err()
    );
    assert!(
        OrderHistoryRequest::builder(account())
            .start_time(submillisecond)
            .build()
            .is_err()
    );
    assert!(
        ReplaceOrderRequest::builder(account(), id())
            .build()
            .is_err()
    );
}

#[tokio::test]
async fn order_guard_observes_revocation_during_admission_and_refunds_capacity() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use webull_client::{RateLimit, RateLimitConfig, RateLimiter};

    let server = MockServer::start_async().await;
    let window = Duration::from_secs(60);
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_order_mutation(
                RateLimit::new(1, window).unwrap_or_else(|error| panic!("limit: {error}")),
            )
            .unwrap_or_else(|error| panic!("mutation limit: {error}")),
    );
    let client = Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("credentials: {error}")),
        Endpoints::custom(&server.base_url()).unwrap_or_else(|error| panic!("endpoint: {error}")),
    )
    .rate_limiter(limiter.clone())
    .admission_timeout(Duration::from_secs(90))
    .build()
    .unwrap_or_else(|error| panic!("client: {error}"));
    authenticate(&server, &client).await;
    let post = server
        .mock_async(|when, then| {
            when.method(POST);
            then.status(200).json_body(
                json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
            );
        })
        .await;

    let allowed = AtomicBool::new(true);
    let request = new_order();
    tokio::time::pause();
    limiter
        .try_acquire(RateLimitKind::OrderMutation)
        .unwrap_or_else(|error| panic!("charge window: {error:?}"));
    let place = client.place_order_if(&request, OrderAdmission::Ordinary, || {
        allowed.load(Ordering::Acquire)
    });
    tokio::pin!(place);
    assert!(futures_util::poll!(&mut place).is_pending());
    allowed.store(false, Ordering::Release);
    tokio::time::advance(window).await;
    tokio::time::resume();
    let refusal = place.await.unwrap_err();
    assert_eq!(refusal.client_order_id(), &id());
    assert_eq!(refusal.disposition(), OrderDisposition::Unsent);
    assert!(matches!(refusal.source_error(), Error::OrderGuardRefused));
    post.assert_calls_async(0).await;
    assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_ok());
}

#[tokio::test]
async fn replacement_guard_refuses_before_send_or_allows_one_attempt() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let replace = server
        .mock_async(|when, then| {
            when.method(POST).path("/trading/orders/replace");
            then.status(200).json_body(
                json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
            );
        })
        .await;
    let request = ReplaceOrderRequest::builder(account(), id())
        .quantity(quantity("0.25"))
        .build()
        .unwrap_or_else(|error| panic!("replace fixture: {error}"));
    let refusal = client
        .replace_order_if(&request, OrderAdmission::Ordinary, || false)
        .await
        .unwrap_err();
    assert_eq!(refusal.client_order_id(), &id());
    assert_eq!(refusal.disposition(), OrderDisposition::Unsent);
    assert!(matches!(refusal.source_error(), Error::OrderGuardRefused));
    replace.assert_calls_async(0).await;
    let mut called = false;
    let ack = client
        .replace_order_if(&request, OrderAdmission::Ordinary, || {
            called = true;
            true
        })
        .await
        .unwrap_or_else(|error| panic!("replace: {error}"));
    assert!(called);
    assert_eq!(ack.client_order_id, id());
    replace.assert_async().await;
}

#[tokio::test]
async fn reserved_admission_refuses_ordinary_but_allows_explicit_exit_and_cancel() {
    use webull_client::{RateLimit, RateLimitConfig, RateLimiter};
    let server = MockServer::start_async().await;
    let limits = RateLimitConfig::default()
        .with_order_mutation(
            RateLimit::new(3, Duration::from_secs(60))
                .unwrap_or_else(|error| panic!("limit: {error}")),
        )
        .unwrap_or_else(|error| panic!("mutation: {error}"))
        .with_exit_reserve(2)
        .unwrap_or_else(|error| panic!("reserve: {error}"));
    let limiter = RateLimiter::new(limits);
    let client = Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("credentials: {error}")),
        Endpoints::custom(&server.base_url()).unwrap_or_else(|error| panic!("endpoint: {error}")),
    )
    .rate_limiter(limiter.clone())
    // Admission refusal below uses paused time. Real fixture connections
    // should not depend on a short wall-clock signing/connect deadline.
    .admission_timeout(Duration::from_secs(5))
    .build()
    .unwrap_or_else(|error| panic!("client: {error}"));
    authenticate(&server, &client).await;
    limiter
        .try_acquire(RateLimitKind::OrderMutation)
        .unwrap_or_else(|error| panic!("charge normal window: {error:?}"));
    let place = server
        .mock_async(|when, then| {
            when.method(POST).path("/trading/orders/place");
            then.status(200).json_body(
                json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
            );
        })
        .await;
    let cancel = server
        .mock_async(|when, then| {
            when.method(POST).path("/trading/orders/cancel");
            then.status(200).json_body(
                json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
            );
        })
        .await;
    tokio::time::pause();
    let error = client
        .place_order(&new_order(), OrderAdmission::Ordinary)
        .await
        .err()
        .unwrap_or_else(|| panic!("ordinary capacity exhausted"));
    tokio::time::resume();
    assert_eq!(error.disposition(), OrderDisposition::Unsent);
    assert!(matches!(
        error.source_error(),
        Error::RateLimitExceeded {
            kind: RateLimitKind::OrderMutation,
            ..
        }
    ));
    place.assert_calls_async(0).await;
    let _ = client
        .place_order(&new_order(), OrderAdmission::Exit)
        .await
        .unwrap_or_else(|error| panic!("exit place: {error}"));
    let _ = client
        .cancel_order(&CancelOrderRequest::new(account(), id()))
        .await
        .unwrap_or_else(|error| panic!("cancel reserve: {error}"));
    place.assert_async().await;
    cancel.assert_async().await;
}

#[derive(Clone, Copy, Debug)]
enum ReplyFailure {
    Disconnect,
    Truncated,
    Delayed,
}

async fn read_request(socket: &mut tokio::net::TcpStream, expected: &[u8]) {
    use tokio::io::AsyncReadExt as _;
    let mut request = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        let count = socket
            .read(&mut chunk)
            .await
            .unwrap_or_else(|error| panic!("fixture read: {error}"));
        assert_ne!(count, 0, "connection closed before fixture request");
        request.extend_from_slice(&chunk[..count]);
        assert!(request.len() < 16_384, "unexpected large fixture request");
        if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            assert!(
                request.starts_with(expected),
                "fixture path/method mismatch"
            );
            let text = std::str::from_utf8(&request[..end])
                .unwrap_or_else(|error| panic!("fixture headers: {error}"));
            let length = text
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length").then(|| {
                        value
                            .trim()
                            .parse::<usize>()
                            .unwrap_or_else(|error| panic!("fixture content-length: {error}"))
                    })
                })
                .unwrap_or(0);
            if request.len() >= end + 4 + length {
                return;
            }
        }
    }
}

async fn fixture_config(listener: &tokio::net::TcpListener) {
    use tokio::io::AsyncWriteExt as _;
    let (mut stream, _) = listener
        .accept()
        .await
        .unwrap_or_else(|error| panic!("fixture accept: {error}"));
    read_request(&mut stream, b"GET /openapi/config HTTP/1.1").await;
    let body = r#"{"token_check_enabled":false}"#;
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap_or_else(|error|panic!("fixture config write: {error}"));
    stream
        .shutdown()
        .await
        .unwrap_or_else(|error| panic!("fixture config shutdown: {error}"));
}

#[tokio::test]
async fn transport_failures_after_mutation_send_remain_ambiguous() {
    use tokio::{io::AsyncWriteExt as _, net::TcpListener};
    for failure in [
        ReplyFailure::Disconnect,
        ReplyFailure::Truncated,
        ReplyFailure::Delayed,
    ] {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|error| panic!("fixture bind: {error}"));
        let url = format!(
            "http://{}",
            listener
                .local_addr()
                .unwrap_or_else(|error| panic!("fixture address: {error}"))
        );
        let client = Client::builder(
            Credentials::new("synthetic-key", "synthetic-secret")
                .unwrap_or_else(|error| panic!("fixture credentials: {error}")),
            Endpoints::custom(&url).unwrap_or_else(|error| panic!("fixture endpoint: {error}")),
        )
        .request_timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
        let fixture = async move {
            fixture_config(&listener).await;
            let (mut stream, _) = listener
                .accept()
                .await
                .unwrap_or_else(|error| panic!("fixture mutation accept: {error}"));
            read_request(&mut stream, b"POST /trading/orders/place HTTP/1.1").await;
            drop(listener);
            match failure {
                ReplyFailure::Disconnect => {}
                ReplyFailure::Truncated => {
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\nX-Request-ID: fixture-truncated\r\nConnection: close\r\n\r\n{\"client_order_id\":\"fixture-order-01\"").await.unwrap_or_else(|error|panic!("fixture write: {error}"));
                    stream
                        .shutdown()
                        .await
                        .unwrap_or_else(|error| panic!("fixture shutdown: {error}"));
                }
                ReplyFailure::Delayed => {
                    // The complete request has arrived before advancing the
                    // caller-owned timer; no race with connection preparation.
                    tokio::time::pause();
                    tokio::time::advance(Duration::from_secs(10)).await;
                    let _ = stream.readable().await;
                    tokio::time::resume();
                }
            }
            // A successful reconnect would be an unexpected second mutation
            // attempt. This fixture owns and closes its listener here.
        };
        let attempt = async {
            client
                .authenticate()
                .await
                .unwrap_or_else(|error| panic!("fixture auth: {error}"));
            client
                .place_order(&new_order(), OrderAdmission::Ordinary)
                .await
                .err()
                .unwrap_or_else(|| panic!("unexpected success"))
        };
        let ((), error) = tokio::join!(fixture, attempt);
        assert_eq!(
            error.disposition(),
            OrderDisposition::Ambiguous,
            "failure shape {failure:?}"
        );
        assert_eq!(error.client_order_id(), &id());
        match failure {
            ReplyFailure::Disconnect => assert!(matches!(
                error.source_error(),
                Error::Transport {
                    category: TransportFailure::ResponseHeadersFailed,
                    ..
                }
            )),
            ReplyFailure::Truncated => {
                assert!(matches!(
                    error.source_error(),
                    Error::HttpBodyUnreadable { status: 200, .. }
                ));
                assert_eq!(error.source_error().request_id(), Some("fixture-truncated"));
            }
            ReplyFailure::Delayed => assert!(matches!(
                error.source_error(),
                Error::Transport {
                    category: TransportFailure::ResponseHeadersTimeout,
                    ..
                }
            )),
        }
    }
}

#[tokio::test]
async fn refused_connection_after_authentication_is_provably_unsent() {
    use webull_client::{RateLimit, RateLimitConfig, RateLimiter};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|error| panic!("fixture bind: {error}"));
    let url = format!(
        "http://{}",
        listener
            .local_addr()
            .unwrap_or_else(|error| panic!("fixture address: {error}"))
    );
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_order_mutation(
                RateLimit::new(1, Duration::from_secs(60))
                    .unwrap_or_else(|error| panic!("limit: {error}")),
            )
            .unwrap_or_else(|error| panic!("config: {error}")),
    );
    let client = Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials: {error}")),
        Endpoints::custom(&url).unwrap_or_else(|error| panic!("endpoint: {error}")),
    )
    .rate_limiter(limiter.clone())
    .build()
    .unwrap_or_else(|error| panic!("client: {error}"));
    let ((), authorization) = tokio::join!(fixture_config(&listener), client.authenticate());
    authorization.unwrap_or_else(|error| panic!("fixture auth: {error}"));
    drop(listener);
    let error = client
        .place_order(&new_order(), OrderAdmission::Ordinary)
        .await
        .err()
        .unwrap_or_else(|| panic!("unexpected mutation success"));
    assert_eq!(error.disposition(), OrderDisposition::Unsent);
    assert!(matches!(
        error.source_error(),
        Error::Transport {
            category: TransportFailure::ConnectionFailed,
            ..
        }
    ));
    assert!(
        limiter.try_acquire(RateLimitKind::OrderMutation).is_ok(),
        "pre-send failure did not refund admission"
    );
}

#[tokio::test]
async fn order_types_and_amount_sizes_serialize_only_applicable_evidence() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let cases = [
        (
            OrderKind::Market,
            OrderSize::Quantity(quantity("0.25")),
            OrderSide::Buy,
            OrderTradingSession::Core,
            TimeInForce::Day,
            json!({"order_type":"MARKET","entrust_type":"QTY","side":"BUY","support_trading_session":"CORE","time_in_force":"DAY","quantity":"0.25"}),
        ),
        (
            OrderKind::StopLoss {
                stop_price: price("100.25"),
            },
            OrderSize::Quantity(quantity("2")),
            OrderSide::Short,
            OrderTradingSession::All,
            TimeInForce::Gtc,
            json!({"order_type":"STOP_LOSS","entrust_type":"QTY","side":"SHORT","support_trading_session":"ALL","time_in_force":"GTC","quantity":"2","stop_price":"100.25"}),
        ),
        (
            OrderKind::StopLossLimit {
                limit_price: price("101.25"),
                stop_price: price("100.25"),
            },
            OrderSize::Quantity(quantity("1")),
            OrderSide::Sell,
            OrderTradingSession::AllDay,
            TimeInForce::Day,
            json!({"order_type":"STOP_LOSS_LIMIT","entrust_type":"QTY","side":"SELL","support_trading_session":"ALL_DAY","time_in_force":"DAY","quantity":"1","limit_price":"101.25","stop_price":"100.25"}),
        ),
        (
            OrderKind::Market,
            OrderSize::CashAmount(
                OrderCashAmount::new(decimal("103.125"))
                    .unwrap_or_else(|error| panic!("amount: {error}")),
            ),
            OrderSide::Buy,
            OrderTradingSession::Core,
            TimeInForce::Day,
            json!({"order_type":"MARKET","entrust_type":"AMOUNT","side":"BUY","support_trading_session":"CORE","time_in_force":"DAY","total_cash_amount":"103.125"}),
        ),
    ];
    for (kind, order_size, side, session, tif, mut fields) in cases {
        fields["client_order_id"] = json!("fixture-order-01");
        fields["combo_type"] = json!("NORMAL");
        fields["instrument_type"] = json!("EQUITY");
        fields["market"] = json!("US");
        fields["symbol"] = json!("AAPL");
        let expected = json!({"account_id":"fixture-account","new_orders":[fields]});
        let request = NewOrderRequest::new(
            account(),
            NewOrder::new(id(), symbol(), side, kind, order_size, session, tif),
        );
        let place = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/trading/orders/place")
                    .json_body(expected.clone());
                then.status(200).json_body(
                    json!({"client_order_id":"fixture-order-01","order_id":"venue-order-1"}),
                );
            })
            .await;
        let result = client
            .place_order(&request, OrderAdmission::Ordinary)
            .await
            .unwrap_or_else(|error| panic!("fixture order class: {error}"));
        assert_eq!(result.client_order_id, id());
        place.assert_async().await;
        place.delete_async().await;
        let preview = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/trading/orders/preview")
                    .json_body(expected.clone());
                then.status(200)
                    .json_body(json!({"estimated_cost":"10","estimated_transaction_fee":"0"}));
            })
            .await;
        let result = client
            .preview_order(&request)
            .await
            .unwrap_or_else(|error| panic!("fixture preview: {error}"));
        assert_eq!(result.estimated_cost, decimal("10"));
        preview.assert_async().await;
        preview.delete_async().await;
    }
}

#[tokio::test]
async fn order_detail_fails_closed_on_required_and_malformed_financial_evidence() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let mut detail = order_row();
    detail["orders"][0]["entrust_type"] = json!("QTY");
    detail["orders"][0]["total_quantity"] = json!("1.5");
    let mut wrong_id = detail.clone();
    wrong_id["orders"][0]["client_order_id"] = json!("other-client-order");
    let mut wrong_numeric = detail.clone();
    wrong_numeric["orders"][0]["total_quantity"] = json!(1.5);
    let mut missing_price = detail.clone();
    missing_price["orders"][0]
        .as_object_mut()
        .unwrap_or_else(|| panic!("fixture shape"))
        .remove("limit_price");
    let mut wrong_combo = detail.clone();
    wrong_combo["combo_type"] = json!("COMBO");
    let mut multiple = detail.clone();
    multiple["orders"] = json!([detail["orders"][0], detail["orders"][0]]);
    for body in [
        order_row(),
        wrong_id,
        wrong_numeric,
        missing_price,
        wrong_combo,
        multiple,
    ] {
        let detail = server
            .mock_async(|when, then| {
                when.method(GET).path("/trading/orders/get");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.order_detail(&account(), &id()).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        detail.assert_async().await;
        detail.delete_async().await;
    }
    detail["orders"][0]["status"] = json!("NEW_VENUE_STATUS");
    let endpoint = server
        .mock_async(|when, then| {
            when.method(GET).path("/trading/orders/get");
            then.status(200).json_body(detail.clone());
        })
        .await;
    let order = client
        .order_detail(&account(), &id())
        .await
        .unwrap_or_else(|error| panic!("unknown status evidence: {error}"));
    assert!(
        matches!(order.order.details.status,OrderStatus::Unknown(ref value) if value.expose_sensitive_text()=="NEW_VENUE_STATUS")
    );
    assert_eq!(order.order.details.status.known_value(), None);
    endpoint.assert_async().await;
}

#[tokio::test]
async fn mutation_accepts_only_object_and_unambiguous_authoritative_evidence() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    for (status, body, expected_client, expected_order) in [
        (
            200,
            r#"["fixture-order-01","venue-order-1",null,null]"#,
            None,
            None,
        ),
        (
            200,
            r#"{"client_order_id":"fixture-order-01","client_order_id":"duplicate","order_id":"venue-order-1"}"#,
            None,
            Some("venue-order-1"),
        ),
        (
            417,
            r#"{"code":"OPENAPI_NO_NIGHT_TRADING_TIME"}"#,
            None,
            None,
        ),
        (
            417,
            r#"{"error_code":"OPENAPI_NO_NIGHT_TRADING_TIME","code":"FUTURE_CODE"}"#,
            None,
            None,
        ),
        (
            417,
            r#"{"error_code":"OPENAPI_NO_NIGHT_TRADING_TIME","client_order_id":"fixture-order-01"}"#,
            Some("fixture-order-01"),
            None,
        ),
        (
            417,
            r#"{"error_code":"OPENAPI_NO_NIGHT_TRADING_TIME","client_order_id":null}"#,
            None,
            None,
        ),
        (
            202,
            r#"{"client_order_id":"fixture-order-01","order_id":"venue-order-1"}"#,
            Some("fixture-order-01"),
            Some("venue-order-1"),
        ),
        (
            500,
            r#"{"order_id":"venue-order-1"}"#,
            None,
            Some("venue-order-1"),
        ),
    ] {
        let place = server
            .mock_async(|when, then| {
                when.method(POST).path("/trading/orders/place");
                then.status(status)
                    .header("x-request-id", "fixture-request")
                    .body(body);
            })
            .await;
        let error = client
            .place_order(&new_order(), OrderAdmission::Ordinary)
            .await
            .err()
            .unwrap_or_else(|| panic!("non-authoritative body accepted"));
        assert_eq!(error.disposition(), OrderDisposition::Ambiguous);
        assert_eq!(error.client_order_id(), &id());
        assert_eq!(
            error
                .evidence()
                .client_order_id
                .as_ref()
                .map(ClientOrderId::as_str),
            expected_client
        );
        assert_eq!(
            error
                .evidence()
                .order_id
                .as_ref()
                .map(webull_client::trading_orders::OrderId::as_str),
            expected_order
        );
        assert_eq!(error.source_error().request_id(), Some("fixture-request"));
        place.assert_async().await;
        place.delete_async().await;
    }
}

#[tokio::test]
async fn order_response_objects_refuse_positional_arrays_at_every_nested_boundary() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let preview = server
        .mock_async(|when, then| {
            when.method(POST).path("/trading/orders/preview");
            then.status(200).json_body(json!(["10", "1"]));
        })
        .await;
    assert!(matches!(
        client.preview_order(&new_order()).await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
    preview.assert_async().await;
    let mut row = order_row();
    row["orders"][0]["entrust_type"] = json!("QTY");
    row["orders"][0]["total_quantity"] = json!("1.5");
    let orders = row["orders"].clone();
    let mut invalid_commission = row.clone();
    invalid_commission["orders"][0]["commission"] = json!(["1", "2"]);
    let mut invalid_fee = row.clone();
    invalid_fee["orders"][0]["fees"] = json!([["GST", "1", "2"]]);
    for body in [
        json!(["fixture-order-01", "NORMAL", orders]),
        invalid_commission,
        invalid_fee,
    ] {
        let detail = server
            .mock_async(|when, then| {
                when.method(GET).path("/trading/orders/get");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.order_detail(&account(), &id()).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        detail.assert_async().await;
        detail.delete_async().await;
    }
    for body in [
        json!([[order_row()], null]),
        json!({"data":[["fixture-order-01","NORMAL",order_row()["orders"]]]}),
    ] {
        let history = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/orders/historical-orders/list");
                then.status(200).json_body(body.clone());
            })
            .await;
        let request = OrderHistoryRequest::builder(account())
            .build()
            .unwrap_or_else(|error| panic!("history: {error}"));
        assert!(matches!(
            client.order_history(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        history.assert_async().await;
        history.delete_async().await;
    }
}

#[tokio::test]
async fn repeated_mutation_fields_preserve_independent_evidence_without_granting_authority() {
    use webull_client::trading_orders::{
        AcknowledgmentBodyState, AcknowledgmentFieldState, OrderId,
    };
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let duplicate_client=server.mock_async(|when,then| {
        when.method(POST).path("/trading/orders/place");
        then.status(200).body(r#"{"client_order_id":"fixture-order-01","client_order_id":"duplicate","order_id":"venue-order-1"}"#);
    }).await;
    let error = client
        .place_order(&new_order(), OrderAdmission::Ordinary)
        .await
        .err()
        .unwrap_or_else(|| panic!("duplicate accepted"));
    assert_eq!(error.disposition(), OrderDisposition::Ambiguous);
    assert_eq!(error.evidence().body_state, AcknowledgmentBodyState::Object);
    assert_eq!(
        error.evidence().client_order_id_state,
        AcknowledgmentFieldState::Duplicate
    );
    assert_eq!(error.evidence().client_order_id, None);
    assert_eq!(
        error
            .evidence()
            .duplicate_client_order_ids
            .iter()
            .map(ClientOrderId::as_str)
            .collect::<Vec<_>>(),
        ["fixture-order-01", "duplicate"]
    );
    assert_eq!(
        error.evidence().order_id_state,
        AcknowledgmentFieldState::Valid
    );
    assert_eq!(
        error.evidence().order_id.as_ref().map(OrderId::as_str),
        Some("venue-order-1")
    );
    duplicate_client.assert_async().await;
    duplicate_client.delete_async().await;
    let duplicate_error=server.mock_async(|when,then| {
        when.method(POST).path("/trading/orders/place");
        then.status(417).body(r#"{"error_code":"OPENAPI_NO_NIGHT_TRADING_TIME","error_code":"OPENAPI_NO_NIGHT_TRADING_TIME"}"#);
    }).await;
    let error = client
        .place_order(&new_order(), OrderAdmission::Ordinary)
        .await
        .err()
        .unwrap_or_else(|| panic!("duplicate accepted"));
    assert_eq!(error.disposition(), OrderDisposition::Ambiguous);
    assert_eq!(
        error.evidence().error_code_state,
        AcknowledgmentFieldState::Duplicate
    );
    assert_eq!(
        error
            .evidence()
            .duplicate_error_codes
            .iter()
            .map(webull_client::VenueMessage::expose_sensitive_text)
            .collect::<Vec<_>>(),
        [
            "OPENAPI_NO_NIGHT_TRADING_TIME",
            "OPENAPI_NO_NIGHT_TRADING_TIME"
        ]
    );
    assert_eq!(error.source_error().canonical_error_code(), None);
    duplicate_error.assert_async().await;
}

#[tokio::test]
async fn dual_order_times_match_milliseconds_to_the_exact_utc_instant() {
    let server = MockServer::start_async().await;
    let client = client_with_region(&server, Some(Region::Mx));
    authenticate(&server, &client).await;
    let listing = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/orders/historical-orders/list");
            then.status(200).json_body(json!({"data":[{
                "client_order_id":"client-3","combo_order_id":"order-5","combo_type":"NORMAL",
                "orders":[{
                    "client_order_id":"client-3","order_id":"order-5","symbol":"TQQQ","side":"SELL",
                    "status":"FILLED","order_type":"MARKET","instrument_type":"EQUITY",
                    "support_trading_session":"CORE","time_in_force":"DAY","entrust_type":"QTY",
                    "filled_price":"52.59","filled_quantity":"1","total_quantity":"1",
                    "place_time":"1798037328000","place_time_at":"2026-12-23T14:48:48.000Z",
                    "filled_time":"1798037328365","filled_time_at":"2026-12-23T14:48:48.365Z"
                }]
            }]}));
        })
        .await;
    let request = OrderHistoryRequest::builder(account())
        .build()
        .expect("history");
    let page = client
        .order_history(&request)
        .await
        .expect("matching timestamp pairs");
    let row = &equity_entry(&page.data[0]).order.details;
    assert_eq!(
        row.place_time,
        Some("2026-12-23T14:48:48Z".parse().expect("UTC"))
    );
    assert_eq!(
        row.filled_time,
        Some("2026-12-23T14:48:48.365Z".parse().expect("UTC"))
    );
    listing.assert_async().await;
}

#[test]
fn order_times_refuse_ambiguous_numeric_units() {
    for text in [
        "1798037328",
        "+1798037328365",
        "1798037328365000",
        "1798037328.365",
    ] {
        let mut group = order_row();
        group["orders"][0]["place_time"] = json!(text);
        assert!(serde_json::from_value::<ListedOrder>(group["orders"][0].clone()).is_err());
    }
}

#[tokio::test]
async fn thailand_child_order_keeps_its_identity_outside_normal_equities() {
    let server = MockServer::start_async().await;
    let client = client_with_region(&server, Some(Region::Th));
    authenticate(&server, &client).await;
    let history = server.mock_async(|when, then| {
        when.method(GET).path("/trading/orders/historical-orders/list");
        then.status(200).json_body(json!({"data":[{
            "client_order_id":"client-58","combo_type":"SLAVE","orders":[{
                "client_order_id":"client-58","filled_price":"0.000000","filled_quantity":"0.000000",
                "instrument_type":"EQUITY","limit_price":"335.870000","order_id":"order-58",
                "order_type":"LIMIT","place_time":"2026-12-28T15:38:54.654Z","place_time_at":"2026-12-28T15:38:54.654Z",
                "side":"BUY","status":"CANCELED","support_trading_session":"CORE","symbol":"AAPL",
                "time_in_force":"GTC","total_quantity":"1.000000"
            }]
        }]}));
    }).await;
    let request = OrderHistoryRequest::builder(account())
        .build()
        .expect("history");
    let page = client.order_history(&request).await.expect("combination");
    let row = outside_entry(&page.data[0]);
    assert_eq!(row.combo_type, ListedComboType::Child);
    assert_eq!(row.reason, OutsideScopeReason::Combination);
    assert_eq!(
        row.client_order_id.as_ref().map(ClientOrderId::as_str),
        Some("client-58")
    );
    assert_eq!(
        row.orders[0]
            .order_id
            .as_ref()
            .expect("venue order")
            .as_str(),
        "order-58"
    );
    history.assert_async().await;
}

#[test]
fn iso_order_time_fields_reject_numeric_epochs() {
    for field in ["place_time_at", "filled_time_at"] {
        let mut group = order_row();
        group["orders"][0][field] = json!("1798037328365");
        assert!(serde_json::from_value::<ListedOrder>(group["orders"][0].clone()).is_err());
    }
}
