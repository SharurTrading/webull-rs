// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! AU market data HTTP contract tests using credential-free loopback fixtures.

use httpmock::prelude::*;
use std::str::FromStr;
use webull_client::{
    Client, Credentials, Decimal, Endpoints, Error, Timestamp,
    market_data::{
        BarTimespan, FootprintRequest, FootprintTimespan, HistoricalBarsQuery,
        HistoricalBarsRequest, QuoteRequest, SnapshotRequest, StockCategory, StockSymbol,
        TickRequest, TradingSession, TradingSessions,
    },
};

fn symbol(value: &str) -> StockSymbol {
    StockSymbol::new(value).unwrap_or_else(|error| panic!("fixture symbol: {error}"))
}

fn sessions(values: &[TradingSession]) -> TradingSessions {
    TradingSessions::new(values).unwrap_or_else(|error| panic!("fixture sessions: {error}"))
}

fn client(server: &MockServer) -> Client {
    Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials: {error}")),
        Endpoints::custom(&server.base_url())
            .unwrap_or_else(|error| panic!("fixture endpoints: {error}")),
    )
    .build()
    .unwrap_or_else(|error| panic!("fixture client: {error}"))
}

async fn authenticate(server: &MockServer, client: &Client) {
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(serde_json::json!({"token_check_enabled": false}));
        })
        .await;
    client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture auth: {error}"));
    config.assert_async().await;
}

fn decimal(value: &str) -> Decimal {
    Decimal::from_str(value).unwrap_or_else(|error| panic!("fixture decimal: {error}"))
}

#[tokio::test]
async fn tick_route_signs_validated_filters_and_decodes_exact_text() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let endpoint = server.mock_async(|when, then| {
        when.method(GET).path("/market-data/stocks/ticks/list")
            .query_param("symbol", "AAPL").query_param("category", "US_STOCK")
            .query_param("count", "2").query_param("trading_sessions", "PRE,RTH,OVN")
            .header("x-version", "v3").header_exists("x-signature")
            .header("x-signature-algorithm", "HMAC-SHA256");
        then.status(200).json_body(serde_json::json!({"symbol":"AAPL","instrument_id":"913256135","result":[
            {"price":"100.1234567890123456789012345","volume":"3.5","time":"1640688000000","side":"N","trading_session":"RTH"}
        ]}));
    }).await;
    let request = TickRequest::new(
        symbol("AAPL"),
        StockCategory::UsStock,
        sessions(&[
            TradingSession::Pre,
            TradingSession::Rth,
            TradingSession::Ovn,
        ]),
    )
    .with_count(2)
    .unwrap_or_else(|error| panic!("fixture count: {error}"));
    let response = client
        .stock_ticks(&request)
        .await
        .unwrap_or_else(|error| panic!("ticks: {error}"));
    assert_eq!(response.symbol.as_str(), "AAPL");
    assert_eq!(response.instrument_id.as_str(), "913256135");
    let tick = &response.result[0];
    assert_eq!(tick.price, decimal("100.1234567890123456789012345"));
    assert_eq!(tick.volume, decimal("3.5"));
    assert_eq!(tick.time.as_millisecond(), 1_640_688_000_000);
    assert_eq!(tick.side.as_str(), "N");
    assert_eq!(tick.trading_session, TradingSession::Rth);
    endpoint.assert_async().await;
}

#[tokio::test]
async fn snapshot_preserves_absence_and_overnight_fields() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let endpoint = server.mock_async(|when, then| {
        when.method(GET).path("/market-data/stocks/snapshots/list")
            .query_param("symbols", "AAPL,GOOG").query_param("category", "US_ETF")
            .query_param("extend_hour_required", "true").query_param("overnight_required", "true")
            .header("x-version", "v3");
        then.status(200).json_body(serde_json::json!([
            {"symbol":"AAPL","ovn_price":"101.25","ovn_last_trade_time":1_640_688_000_000_i64,"ovn_bid_size":"8.25","extend_hour_volume":"0.01","price":"100"},
            {"symbol":"GOOG"}
        ]));
    }).await;
    let request = SnapshotRequest::new(vec![symbol("AAPL"), symbol("GOOG")], StockCategory::UsEtf)
        .unwrap_or_else(|error| panic!("fixture request: {error}"))
        .with_extended_hours(true)
        .with_overnight(true);
    let response = client
        .stock_snapshots(&request)
        .await
        .unwrap_or_else(|error| panic!("snapshots: {error}"));
    assert_eq!(response[0].ovn_price, Some(decimal("101.25")));
    assert_eq!(
        response[0]
            .ovn_last_trade_time
            .map(Timestamp::as_millisecond),
        Some(1_640_688_000_000)
    );
    assert_eq!(response[0].ovn_bid_size, Some(decimal("8.25")));
    assert_eq!(response[0].extend_hour_volume, Some(decimal("0.01")));
    assert_eq!(response[0].open, None);
    assert_eq!(response[1].instrument_id, None);
    assert_eq!(response[1].price, None);
    endpoint.assert_async().await;
}

#[tokio::test]
async fn quotes_preserve_l2_detail_and_source_order() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let endpoint = server.mock_async(|when, then| {
        when.method(GET).path("/market-data/stocks/depths/list")
            .query_param("symbol","AAPL").query_param("category","US_STOCK")
            .query_param("depth","50").query_param("overnight_required","true")
            .header("x-version","v3");
        then.status(200).json_body(serde_json::json!({"symbol":"AAPL","instrument_id":"1","quote_time":"1640688000000",
            "asks":[{"price":"101.01","size":"1","order":[{"mpid":"NSDQ","size":"1"}],"broker":[{"bid":"01","name":"Broker"}]}],
            "bids":[{"price":"99.1","size":"5"},{"price":"98.1","size":"0.5"}]}));
    }).await;
    let request = QuoteRequest::new(symbol("AAPL"), StockCategory::UsStock, 50)
        .unwrap_or_else(|error| panic!("fixture depth: {error}"))
        .with_overnight(true);
    let response = client
        .stock_quotes(&request)
        .await
        .unwrap_or_else(|error| panic!("quotes: {error}"));
    assert_eq!(response.bids[1].size, decimal("0.5"));
    assert_eq!(
        response.asks[0]
            .order
            .as_ref()
            .map(|items| items[0].mpid.as_str()),
        Some("NSDQ")
    );
    assert_eq!(
        response.asks[0]
            .broker
            .as_ref()
            .map(|items| items[0].bid.as_str()),
        Some("01")
    );
    assert_eq!(response.bids[0].order, None);
    endpoint.assert_async().await;
}

#[tokio::test]
async fn footprint_has_exact_price_volume_map_and_constrained_sessions() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let endpoint=server.mock_async(|when,then| {
        when.method(GET).path("/market-data/stocks/footprints/list")
            .query_param("symbols","AAPL,GOOG").query_param("category","US_STOCK")
            .query_param("timespan","M5").query_param("count","3")
            .query_param("real_time_required","true").query_param("trading_sessions","PRE,RTH");
        then.status(200).json_body(serde_json::json!([{"symbol":"AAPL","instrument_id":"1","result":[{
            "time":"2025-09-30T05:47:00.000+0000","trading_session":"RTH","total":"1000","delta":"-200","buy_total":"400","sell_total":"600",
            "buy_detail":{"24.20":"100","24.21":"60"},"sell_detail":{"24.20":"50"}
        }]}]));
    }).await;
    let request =
        FootprintRequest::builder(vec![symbol("AAPL"), symbol("GOOG")], FootprintTimespan::M5)
            .count(3)
            .real_time_required(true)
            .trading_sessions(sessions(&[TradingSession::Pre, TradingSession::Rth]))
            .build()
            .unwrap_or_else(|error| panic!("request: {error}"));
    let response = client
        .stock_footprints(&request)
        .await
        .unwrap_or_else(|error| panic!("footprints: {error}"));
    let footprint = &response[0].result[0];
    assert_eq!(footprint.delta, decimal("-200"));
    assert_eq!(
        footprint.buy_detail.get(&decimal("24.20")),
        Some(&decimal("100"))
    );
    assert_eq!(footprint.time.to_string(), "2025-09-30T05:47:00Z");
    endpoint.assert_async().await;
}

#[tokio::test]
async fn batch_and_single_bars_use_current_batch_contract() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let response = serde_json::json!({"result":[{"symbol":"AAPL","instrument_id":"1","result":[{"time":"2021-12-28T09:00:09.945+0000","open":"150.25","close":"152.3","high":"153.15","low":"149.8","volume":"1250000","trading_sessions":"PRE,RTH"}]}]});
    let endpoint=server.mock_async(|when,then| {
        when.method(POST).path("/market-data/stocks/bars/list")
            .header("x-version","v3").header("Content-Type","application/json")
            .json_body(serde_json::json!({"symbols":["AAPL","GOOG"],"category":"US_STOCK","timespan":"M1","count":1650,"real_time_required":false,"trading_sessions":"PRE,RTH"}));
        then.status(200).json_body(response.clone());
    }).await;
    let query = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::M1)
        .count(1650)
        .real_time_required(false)
        .trading_sessions(sessions(&[TradingSession::Pre, TradingSession::Rth]))
        .build()
        .unwrap_or_else(|error| panic!("fixture query: {error}"));
    let request = HistoricalBarsRequest::new(vec![symbol("AAPL"), symbol("GOOG")], query.clone())
        .unwrap_or_else(|error| panic!("request: {error}"));
    let bars = client
        .stock_historical_bars_batch(&request)
        .await
        .unwrap_or_else(|error| panic!("batch: {error}"));
    assert_eq!(bars.result.len(), 1);
    assert_eq!(
        bars.result[0].result[0].time.to_string(),
        "2021-12-28T09:00:09.945Z"
    );
    assert_eq!(
        bars.result[0].result[0]
            .trading_sessions
            .as_ref()
            .map(TradingSessions::as_slice),
        Some(&[TradingSession::Pre, TradingSession::Rth][..])
    );
    endpoint.assert_async().await;
    let single=server.mock_async(|when,then| {
        when.method(POST).path("/market-data/stocks/bars/list")
            .json_body(serde_json::json!({"symbols":["AAPL"],"category":"US_STOCK","timespan":"M1","count":1650,"real_time_required":false,"trading_sessions":"PRE,RTH"}));
        then.status(200).json_body(response.clone());
    }).await;
    let bars = client
        .stock_historical_bars(&symbol("AAPL"), &query)
        .await
        .unwrap_or_else(|error| panic!("single: {error}"));
    assert_eq!(bars.result[0].symbol.as_str(), "AAPL");
    single.assert_async().await;
}

#[test]
fn constructors_reject_invalid_identity_and_documented_bounds() {
    assert!(StockSymbol::new("").is_err());
    assert!(StockSymbol::new("AAPL,GOOG").is_err());
    assert!(TradingSessions::new(&[]).is_err());
    assert!(TradingSessions::new(&[TradingSession::Pre, TradingSession::Pre]).is_err());
    assert!(
        TickRequest::new(
            symbol("AAPL"),
            StockCategory::UsStock,
            sessions(&[TradingSession::Rth])
        )
        .with_count(1001)
        .is_err()
    );
    assert!(SnapshotRequest::new(vec![symbol("AAPL"); 101], StockCategory::UsStock).is_err());
    assert!(QuoteRequest::new(symbol("AAPL"), StockCategory::UsStock, 0).is_err());
    assert!(QuoteRequest::new(symbol("AAPL"), StockCategory::UsStock, 51).is_err());
    assert!(
        FootprintRequest::builder(vec![symbol("AAPL")], FootprintTimespan::M5)
            .trading_sessions(sessions(&[TradingSession::Ovn]))
            .build()
            .is_err()
    );
    assert!(
        FootprintRequest::builder(vec![symbol("AAPL")], FootprintTimespan::M5)
            .count(1201)
            .build()
            .is_err()
    );
    assert!(
        HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
            .count(1201)
            .build()
            .is_err()
    );
    assert!(
        HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::M1)
            .count(1651)
            .build()
            .is_err()
    );
}

#[tokio::test]
async fn malformed_decimal_and_wrong_identity_fail_with_http_evidence() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let request = TickRequest::new(
        symbol("AAPL"),
        StockCategory::UsStock,
        sessions(&[TradingSession::Rth]),
    );
    for (symbol, price) in [
        ("AAPL", serde_json::json!(0.5)),
        (
            "AAPL",
            serde_json::json!("0.123456789012345678901234567891"),
        ),
        ("GOOG", serde_json::json!("1")),
    ] {
        let endpoint=server.mock_async(|when,then| {
            when.method(GET).path("/market-data/stocks/ticks/list");
            then.status(200).json_body(serde_json::json!({"symbol":symbol,"instrument_id":"1","result":[{"price":price,"volume":"1","time":"1640688000000","trading_session":"RTH","side":"N"}]}));
        }).await;
        assert!(matches!(
            client.stock_ticks(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.delete_async().await;
    }
}

#[tokio::test]
async fn missing_authentication_refuses_before_network() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    let endpoint = server
        .mock_async(|when, then| {
            when.method(GET).path("/market-data/stocks/ticks/list");
            then.status(200);
        })
        .await;
    let request = TickRequest::new(
        symbol("AAPL"),
        StockCategory::UsStock,
        sessions(&[TradingSession::Rth]),
    );
    assert!(matches!(
        client.stock_ticks(&request).await,
        Err(Error::AuthenticationRequired)
    ));
    endpoint.assert_calls_async(0).await;
}

#[tokio::test]
async fn snapshot_rejects_duplicate_symbols_missing_identity_and_json_numbers() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let request = SnapshotRequest::new(vec![symbol("AAPL")], StockCategory::UsStock)
        .unwrap_or_else(|error| panic!("snapshot: {error}"));
    let invalid = [
        serde_json::json!([{"symbol":"AAPL"},{"symbol":"AAPL"}]),
        serde_json::json!([{"symbol":"GOOG"}]),
        serde_json::json!([{"price":"10"}]),
        serde_json::json!([{"symbol":"AAPL","price":0.5}]),
        serde_json::json!([{"symbol":"AAPL","last_trade_time":"1640688000000"}]),
    ];
    for body in invalid {
        let endpoint = server
            .mock_async(|when, then| {
                when.method(GET).path("/market-data/stocks/snapshots/list");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.stock_snapshots(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.assert_async().await;
        endpoint.delete_async().await;
    }
}

#[tokio::test]
async fn footprints_fail_for_missing_detail_duplicate_price_and_invalid_quantity() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let request = FootprintRequest::builder(vec![symbol("AAPL")], FootprintTimespan::M1)
        .build()
        .unwrap_or_else(|error| panic!("footprint: {error}"));
    for body in [
        r#"[{"symbol":"AAPL","instrument_id":"1","result":[{"time":"2025-09-30T05:47:00.000+0000","trading_session":"RTH","total":"0","buy_total":"0","sell_total":"0","buy_detail":{},"sell_detail":{}}]}]"#,
        r#"[{"symbol":"AAPL","instrument_id":"1","result":[{"time":"2025-09-30T05:47:00.000+0000","trading_session":"RTH","total":"0","delta":"0","buy_total":"0","sell_total":"0","buy_detail":{"24.2":"1","24.20":"2"},"sell_detail":{}}]}]"#,
        r#"[{"symbol":"AAPL","instrument_id":"1","result":[{"time":"2025-09-30T05:47:00.000+0000","trading_session":"RTH","total":"0","delta":"0","buy_total":"0","sell_total":"0","buy_detail":{"24.2":1},"sell_detail":{}}]}]"#,
    ] {
        let endpoint = server
            .mock_async(|when, then| {
                when.method(GET).path("/market-data/stocks/footprints/list");
                then.status(200)
                    .header("Content-Type", "application/json")
                    .body(body);
            })
            .await;
        assert!(matches!(
            client.stock_footprints(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.assert_async().await;
        endpoint.delete_async().await;
    }
}

#[tokio::test]
async fn bars_preserve_unix_millisecond_strings_and_omitted_filters() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let endpoint=server.mock_async(|when,then| {
        when.method(POST).path("/market-data/stocks/bars/list").json_body(serde_json::json!({"symbols":["AAPL"],"category":"US_ETF","timespan":"D"}));
        then.status(200).json_body(serde_json::json!({"result":[{"symbol":"AAPL","instrument_id":"1","result":[{"time":"1640688000000","trading_sessions":"RTH","open":"1","close":"1","high":"1","low":"1","volume":"0"}]}]}));
    }).await;
    let query = HistoricalBarsQuery::builder(StockCategory::UsEtf, BarTimespan::D)
        .build()
        .unwrap_or_else(|error| panic!("query: {error}"));
    let response = client
        .stock_historical_bars(&symbol("AAPL"), &query)
        .await
        .unwrap_or_else(|error| panic!("bars: {error}"));
    assert_eq!(
        response.result[0].result[0].time.as_millisecond(),
        1_640_688_000_000
    );
    assert_eq!(response.result[0].result[0].volume, Decimal::ZERO);
    endpoint.assert_async().await;
}

#[tokio::test]
async fn observed_au_quote_integer_time_and_empty_daily_session_are_preserved() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let quotes = server
        .mock_async(|when, then| {
            when.method(GET).path("/market-data/stocks/depths/list");
            then.status(200).json_body(serde_json::json!({
                "symbol":"AAPL", "instrument_id":"1", "quote_time": 1_640_688_000_000_i64,
                "asks":[{"price":"1.01","size":"2"}], "bids":[{"price":"1.00","size":"3"}]
            }));
        })
        .await;
    let bars = server.mock_async(|when, then| {
        when.method(POST).path("/market-data/stocks/bars/list");
        then.status(200).json_body(serde_json::json!({"result":[{
            "symbol":"AAPL", "instrument_id":"1", "result":[
                {"time":"2021-12-28T00:00:00.000+0000", "open":"1", "close":"1", "high":"1", "low":"1", "volume":"3", "trading_session":""}
            ]}]}));
    }).await;
    let quote_request = QuoteRequest::new(symbol("AAPL"), StockCategory::UsStock, 1)
        .unwrap_or_else(|error| panic!("fixture quote: {error}"));
    let quote = client
        .stock_quotes(&quote_request)
        .await
        .unwrap_or_else(|error| panic!("observed numeric quote time: {error}"));
    assert_eq!(quote.quote_time.as_millisecond(), 1_640_688_000_000);
    let query = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
        .build()
        .unwrap_or_else(|error| panic!("fixture query: {error}"));
    let response = client
        .stock_historical_bars(&symbol("AAPL"), &query)
        .await
        .unwrap_or_else(|error| panic!("observed daily bar session: {error}"));
    assert!(response.result[0].result[0].trading_sessions.is_none());
    quotes.assert_async().await;
    bars.assert_async().await;
}

#[tokio::test]
async fn ticks_reject_positional_arrays_at_envelope_and_nested_record_boundaries() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let request = TickRequest::new(
        symbol("AAPL"),
        StockCategory::UsStock,
        sessions(&[TradingSession::Rth]),
    );
    for body in [
        serde_json::json!(["AAPL", "1", [["1640688000000", "100", "2", "N", "RTH"]]]),
        serde_json::json!({"symbol":"AAPL","instrument_id":"1","result":[["1640688000000", "100", "2", "N", "RTH"]]}),
    ] {
        let endpoint = server
            .mock_async(|when, then| {
                when.method(GET).path("/market-data/stocks/ticks/list");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.stock_ticks(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.assert_async().await;
        endpoint.delete_async().await;
    }
}

#[tokio::test]
async fn history_requires_named_envelope_security_rows_and_bar_objects() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let query = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
        .build()
        .expect("fixture query");
    for body in [
        serde_json::json!([[]]),
        serde_json::json!({"result":[["AAPL","1",[]]]}),
        serde_json::json!({"result":[{"symbol":"AAPL","instrument_id":"1","result":[["1640688000000","1","1","1","1","1","RTH"]]}]}),
    ] {
        let endpoint = server
            .mock_async(|when, then| {
                when.method(POST).path("/market-data/stocks/bars/list");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.stock_historical_bars(&symbol("AAPL"), &query).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.assert_async().await;
        endpoint.delete_async().await;
    }
}

#[tokio::test]
async fn quotes_reject_positional_envelopes_levels_and_order_broker_attributions() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let request =
        QuoteRequest::new(symbol("AAPL"), StockCategory::UsStock, 1).expect("fixture quote");
    for body in [
        serde_json::json!(["AAPL", "1", "1640688000000", [], []]),
        serde_json::json!({"symbol":"AAPL","instrument_id":"1","quote_time":"1640688000000","asks":[["1","2",null,null]],"bids":[]}),
        serde_json::json!({"symbol":"AAPL","instrument_id":"1","quote_time":"1640688000000","asks":[{"price":"1","size":"2","order":[["000MPID","2"]]}],"bids":[]}),
        serde_json::json!({"symbol":"AAPL","instrument_id":"1","quote_time":"1640688000000","asks":[],"bids":[{"price":"1","size":"2","broker":[["000BKR","Fixture broker"]]}]}),
    ] {
        let endpoint = server
            .mock_async(|when, then| {
                when.method(GET).path("/market-data/stocks/depths/list");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.stock_quotes(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.assert_async().await;
        endpoint.delete_async().await;
    }
}

#[tokio::test]
async fn snapshot_and_footprint_lists_require_object_rows() {
    let server = MockServer::start_async().await;
    let client = client(&server);
    authenticate(&server, &client).await;
    let snapshots = SnapshotRequest::new(vec![symbol("AAPL")], StockCategory::UsStock)
        .expect("fixture snapshots");
    let mut row = vec![serde_json::json!("AAPL")];
    row.resize(34, serde_json::Value::Null);
    let endpoint = server
        .mock_async(|when, then| {
            when.method(GET).path("/market-data/stocks/snapshots/list");
            then.status(200).json_body(serde_json::json!([row]));
        })
        .await;
    assert!(matches!(
        client.stock_snapshots(&snapshots).await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
    endpoint.assert_async().await;
    let request = FootprintRequest::builder(vec![symbol("AAPL")], FootprintTimespan::M1)
        .build()
        .expect("fixture footprints");
    for body in [
        serde_json::json!([["AAPL", "1", []]]),
        serde_json::json!([{"symbol":"AAPL","instrument_id":"1","result":[["1640688000000","RTH","0","0","0","0",{},{}]]}]),
    ] {
        let endpoint = server
            .mock_async(|when, then| {
                when.method(GET).path("/market-data/stocks/footprints/list");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.stock_footprints(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.assert_async().await;
        endpoint.delete_async().await;
    }
}
