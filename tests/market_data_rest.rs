// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Regional market data HTTP contract tests using credential-free loopback fixtures.

use httpmock::prelude::*;
use std::str::FromStr;
use webull_client::{
    Client, Credentials, Decimal, Endpoints, Environment, Error, Region, Timestamp,
    market_data::{
        BarAdjustment, BarTimespan, FootprintRequest, FootprintTimespan, HistoricalBarSessions,
        HistoricalBarsQuery, HistoricalBarsRequest, MarketDataRequestError, QuoteRequest,
        SnapshotRequest, StockCategory, StockSymbol, TickRequest, TradingSession, TradingSessions,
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

fn regional_client(server: &MockServer, region: Region) -> Client {
    Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret").expect("fixture credentials"),
        Endpoints::custom_for_region(region, Environment::Production, &server.base_url())
            .expect("fixture endpoints"),
    )
    .build()
    .expect("fixture client")
}

const REGIONS: [Region; 12] = [
    Region::Us,
    Region::Hk,
    Region::Jp,
    Region::Sg,
    Region::Th,
    Region::Au,
    Region::My,
    Region::Uk,
    Region::Br,
    Region::Mx,
    Region::Za,
    Region::Eu,
];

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
    assert_eq!(tick.trading_session, Some(TradingSession::Rth));
    endpoint.assert_async().await;
}

#[tokio::test]
async fn regional_tick_and_bar_session_omissions_match_each_reference() {
    for region in REGIONS {
        let server = MockServer::start_async().await;
        let client = regional_client(&server, region);
        authenticate(&server, &client).await;
        let ticks = server.mock_async(|when, then| {
            when.method(GET).path("/market-data/stocks/ticks/list").query_param("symbol", "AAPL");
            then.status(200).json_body(serde_json::json!({"symbol":"AAPL","instrument_id":"1","result":[
                {"price":"100.1234567890123456789012345","volume":"0.5","time":"1640688000000","side":"N"}
            ]}));
        }).await;
        let request = TickRequest::new(
            symbol("AAPL"),
            StockCategory::UsStock,
            sessions(&[TradingSession::Rth]),
        );
        let result = client.stock_ticks(&request).await;
        if matches!(region, Region::Au | Region::Us | Region::Za) {
            assert!(
                matches!(result, Err(Error::HttpDecode { status: 200, .. })),
                "{region}"
            );
        } else {
            assert_eq!(
                result
                    .expect("regional tick sessions omission accepted")
                    .result[0]
                    .trading_session,
                None,
                "{region}"
            );
        }
        ticks.assert_async().await;
        let bars = server.mock_async(|when, then| {
            when.method(POST).path("/market-data/stocks/bars/list")
                .json_body(serde_json::json!({"symbols":["AAPL"], "category":"US_STOCK", "timespan":"D"}));
            then.status(200).json_body(serde_json::json!({"result":[{"symbol":"AAPL","instrument_id":"1","result":[
                {"time":"1640688000000","open":"1","close":"2","high":"2","low":"1","volume":"0.25"}
            ]}]}));
        }).await;
        let query = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
            .build()
            .expect("fixture query");
        let result = client.stock_historical_bars(&symbol("AAPL"), &query).await;
        if matches!(region, Region::Au | Region::Za) {
            assert!(
                matches!(result, Err(Error::HttpDecode { status: 200, .. })),
                "{region}"
            );
        } else {
            assert_eq!(
                result
                    .expect("regional bar sessions omission accepted")
                    .result[0]
                    .result[0]
                    .trading_sessions,
                HistoricalBarSessions::Omitted,
                "{region}"
            );
        }
        bars.assert_async().await;
    }
}

#[tokio::test]
async fn region_specific_quote_order_presence_is_enforced() {
    for region in REGIONS {
        let server = MockServer::start_async().await;
        let client = regional_client(&server, region);
        authenticate(&server, &client).await;
        let quotes = server.mock_async(|when, then| {
            when.method(GET).path("/market-data/stocks/depths/list").query_param("symbol", "AAPL");
            then.status(200).json_body(serde_json::json!({"symbol":"AAPL","instrument_id":"1","quote_time":"1640688000000",
                "asks":[{"price":"101.01","size":"1"}],"bids":[]}));
        }).await;
        let request =
            QuoteRequest::new(symbol("AAPL"), StockCategory::UsStock, 1).expect("fixture depth");
        let result = client.stock_quotes(&request).await;
        if matches!(region, Region::Us | Region::Hk) {
            assert!(
                matches!(result, Err(Error::HttpDecode { status: 200, .. })),
                "{region}"
            );
        } else {
            assert!(result.is_ok(), "{region}: {result:?}");
        }
        quotes.assert_async().await;
        if matches!(region, Region::Us | Region::Hk) {
            let order = server.mock_async(|when, then| {
                when.method(GET).path("/market-data/stocks/depths/list").query_param("symbol", "GOOG");
                then.status(200).json_body(serde_json::json!({"symbol":"GOOG","instrument_id":"2","quote_time":"1640688000000",
                    "asks":[{"price":"101.01","size":"1","order":[]}],"bids":[{"price":"99.01","size":"1","order":[]}]}));
            }).await;
            let request = QuoteRequest::new(symbol("GOOG"), StockCategory::UsStock, 1)
                .expect("fixture depth");
            let result = client.stock_quotes(&request).await;
            assert!(
                matches!(result, Ok(quotes) if quotes.asks[0].order == Some(vec![]) && quotes.bids[0].order == Some(vec![])),
                "{region}"
            );
            order.assert_async().await;
        }
    }
}

#[tokio::test]
async fn documented_regional_session_omissions_do_not_accept_malformed_present_values() {
    let server = MockServer::start_async().await;
    let client = regional_client(&server, Region::Jp);
    authenticate(&server, &client).await;
    let ticks = server.mock_async(|when, then| {
        when.method(GET).path("/market-data/stocks/ticks/list");
        then.status(200).json_body(serde_json::json!({"symbol":"AAPL","instrument_id":"1","result":[
            {"price":"100","volume":"0.5","time":"1640688000000","side":"N","trading_session":null}
        ]}));
    }).await;
    let request = TickRequest::new(
        symbol("AAPL"),
        StockCategory::UsStock,
        sessions(&[TradingSession::Rth]),
    );
    assert!(matches!(
        client.stock_ticks(&request).await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
    ticks.assert_async().await;
    let bars = server.mock_async(|when, then| {
        when.method(POST).path("/market-data/stocks/bars/list");
        then.status(200).json_body(serde_json::json!({"result":[{"symbol":"AAPL","instrument_id":"1","result":[
            {"time":"1640688000000","open":"1","close":"2","high":"2","low":"1","volume":"0.25","trading_session":null}
        ]}]}));
    }).await;
    let query = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
        .build()
        .expect("fixture bars");
    assert!(matches!(
        client.stock_historical_bars(&symbol("AAPL"), &query).await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
    bars.assert_async().await;
}

#[tokio::test]
async fn eu_routes_refuse_etf_category_before_dispatch() {
    let server = MockServer::start_async().await;
    let client = regional_client(&server, Region::Eu);
    authenticate(&server, &client).await;
    let unwanted = server
        .mock_async(|when, then| {
            when.path_prefix("/market-data/stocks/");
            then.status(500);
        })
        .await;
    let tick = TickRequest::new(
        symbol("SPY"),
        StockCategory::UsEtf,
        sessions(&[TradingSession::Rth]),
    );
    let snapshot =
        SnapshotRequest::new(vec![symbol("SPY")], StockCategory::UsEtf).expect("fixture snapshot");
    let quote = QuoteRequest::new(symbol("SPY"), StockCategory::UsEtf, 1).expect("fixture quote");
    let bars = HistoricalBarsQuery::builder(StockCategory::UsEtf, BarTimespan::D)
        .build()
        .expect("fixture bars");
    assert!(matches!(
        client.stock_ticks(&tick).await,
        Err(Error::Validation(_))
    ));
    assert!(matches!(
        client.stock_snapshots(&snapshot).await,
        Err(Error::Validation(_))
    ));
    assert!(matches!(
        client.stock_quotes(&quote).await,
        Err(Error::Validation(_))
    ));
    assert!(matches!(
        client.stock_historical_bars(&symbol("SPY"), &bars).await,
        Err(Error::Validation(_))
    ));
    assert_eq!(unwanted.calls_async().await, 0);
}

#[tokio::test]
async fn us_and_hk_snapshot_additional_scalars_preserve_exact_string_values() {
    for region in [Region::Us, Region::Hk] {
        let server = MockServer::start_async().await;
        let client = regional_client(&server, region);
        authenticate(&server, &client).await;
        let fields = server.mock_async(|when, then| {
            when.method(GET).path("/market-data/stocks/snapshots/list").query_param("symbols", "AAPL,GOOG");
            then.status(200).json_body(serde_json::json!([
                {"symbol":"AAPL","turnover":"0.0000000000000000000000000001","eps":"7.465","eps_ttm":"-0.15","lot_size":"1","bps":"4.991"},
                {"symbol":"GOOG"}
            ]));
        }).await;
        let request =
            SnapshotRequest::new(vec![symbol("AAPL"), symbol("GOOG")], StockCategory::UsStock)
                .expect("fixture snapshot");
        let response = client
            .stock_snapshots(&request)
            .await
            .expect("regional snapshot");
        assert_eq!(
            response[0].turnover,
            Some(decimal("0.0000000000000000000000000001"))
        );
        assert_eq!(response[0].eps, Some(decimal("7.465")));
        assert_eq!(response[0].eps_ttm, Some(decimal("-0.15")));
        assert_eq!(response[0].lot_size, Some(decimal("1")));
        assert_eq!(response[0].bps, Some(decimal("4.991")));
        assert_eq!(response[1].turnover, None);
        fields.assert_async().await;
        let malformed = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/market-data/stocks/snapshots/list")
                    .query_param("symbols", "AAPL");
                then.status(200)
                    .json_body(serde_json::json!([{"symbol":"AAPL","eps":7.465}]));
            })
            .await;
        let request = SnapshotRequest::new(vec![symbol("AAPL")], StockCategory::UsStock)
            .expect("fixture snapshot");
        assert!(matches!(
            client.stock_snapshots(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        malformed.assert_async().await;
    }
}

#[tokio::test]
async fn regional_bar_batches_send_each_bound_alone_and_preserve_adjacent_bars() {
    let at = Timestamp::from_millisecond(1_735_828_260_000).expect("fixture timestamp");
    for region in REGIONS {
        let server = MockServer::start_async().await;
        let client = regional_client(&server, region);
        authenticate(&server, &client).await;
        let query = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::M1)
            .trading_sessions(sessions(&[TradingSession::Rth]));
        for (key, builder) in [
            ("start_time", query.clone().start_time(at)),
            ("end_time", query.end_time(at)),
        ] {
            let endpoint = server
                .mock_async(|when, then| {
                    when.method(POST)
                        .path("/market-data/stocks/bars/list")
                        .header("x-version", "v3")
                        .header_exists("x-signature")
                        .json_body(serde_json::json!({
                            "symbols": ["AAPL", "GOOG"], "category": "US_STOCK",
                            "timespan": "M1", "trading_sessions": "RTH",
                            (key): 1_735_828_260_000_i64
                        }));
                    then.status(200).json_body(serde_json::json!({"result": [{
                        "symbol": "AAPL", "instrument_id": "1", "result": [{
                            "time": "2025-01-02T14:30:00.000+0000",
                            "open": "150", "close": "151", "high": "151", "low": "150",
                            "volume": "25", "trading_sessions": "RTH"
                        }]
                    }]}));
                })
                .await;
            let request = HistoricalBarsRequest::new(
                vec![symbol("AAPL"), symbol("GOOG")],
                builder.build().expect("fixture query"),
            )
            .expect("fixture batch");
            let bars = client
                .stock_historical_bars_batch(&request)
                .await
                .unwrap_or_else(|error| panic!("{key} in {region}: {error}"));
            endpoint.assert_async().await;
            assert_eq!(bars.result.len(), 1);
            assert_eq!(
                bars.result[0].result[0].time.to_string(),
                "2025-01-02T14:30:00Z"
            );
        }
    }
}

#[tokio::test]
async fn all_regions_send_bar_time_bounds_and_keep_adjustments_regional() {
    let start = Timestamp::from_millisecond(1_711_262_998_500).expect("fixture start");
    let end = Timestamp::from_millisecond(1_711_349_398_500).expect("fixture end");
    for region in REGIONS {
        let server = MockServer::start_async().await;
        let client = regional_client(&server, region);
        authenticate(&server, &client).await;
        let bounds = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::M5)
            .start_time(start)
            .end_time(end)
            .real_time_required(false)
            .build()
            .expect("fixture query");
        let adjustment = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::M5)
            .start_time(start)
            .end_time(end)
            .adjust_type(BarAdjustment::Forward)
            .build()
            .expect("fixture query");
        let time_bounds = server.mock_async(|when, then| {
            when.method(POST).path("/market-data/stocks/bars/list").header("x-version", "v3").header_exists("x-signature")
                .json_body(serde_json::json!({"symbols":["AAPL"],"category":"US_STOCK","timespan":"M5","start_time":1_711_262_998_500_i64,"end_time":1_711_349_398_500_i64,"real_time_required":false}));
            then.status(200).json_body(serde_json::json!({"result":[]}));
        }).await;
        let adjusted = server.mock_async(|when, then| {
            when.method(POST).path("/market-data/stocks/bars/list")
                .json_body(serde_json::json!({"symbols":["AAPL"],"category":"US_STOCK","timespan":"M5","start_time":1_711_262_998_500_i64,"end_time":1_711_349_398_500_i64,"adjust_type":"PRE_ADJ"}));
            then.status(200).json_body(serde_json::json!({"result":[]}));
        }).await;
        let symbol = symbol("AAPL");
        client
            .stock_historical_bars(&symbol, &bounds)
            .await
            .unwrap_or_else(|error| panic!("time bounds in {region}: {error}"));
        time_bounds.assert_async().await;
        if matches!(region, Region::Us | Region::Hk) {
            client
                .stock_historical_bars(&symbol, &adjustment)
                .await
                .expect("documented adjustment");
            adjusted.assert_async().await;
        } else {
            assert!(
                matches!(
                    client.stock_historical_bars(&symbol, &adjustment).await,
                    Err(Error::Validation(_))
                ),
                "{region}"
            );
            assert_eq!(adjusted.calls_async().await, 0);
        }
    }
    assert!(matches!(
        HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
            .start_time(end)
            .end_time(start)
            .build(),
        Err(MarketDataRequestError::TimeRange)
    ));
    assert!(matches!(
        HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
            .start_time(Timestamp::from_nanosecond(1).expect("fixture submillisecond"))
            .build(),
        Err(MarketDataRequestError::TimePrecision)
    ));
}

#[tokio::test]
async fn regional_timespan_enums_refuse_other_regions_values_before_dispatch() {
    for region in [Region::Au, Region::Jp, Region::Us] {
        let server = MockServer::start_async().await;
        let client = regional_client(&server, region);
        authenticate(&server, &client).await;
        let seconds = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/market-data/stocks/footprints/list")
                    .query_param("timespan", "S5");
                then.status(200).json_body(serde_json::json!([]));
            })
            .await;
        let minute = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/market-data/stocks/footprints/list")
                    .query_param("timespan", "M15");
                then.status(200).json_body(serde_json::json!([]));
            })
            .await;
        let seconds_request =
            FootprintRequest::builder(vec![symbol("AAPL")], FootprintTimespan::S5)
                .build()
                .expect("fixture request");
        let minute_request =
            FootprintRequest::builder(vec![symbol("AAPL")], FootprintTimespan::M15)
                .build()
                .expect("fixture request");
        if region == Region::Jp {
            assert!(matches!(
                client.stock_footprints(&seconds_request).await,
                Err(Error::Validation(_))
            ));
            assert_eq!(seconds.calls_async().await, 0);
            client
                .stock_footprints(&minute_request)
                .await
                .expect("JP documented footprint timespan");
            minute.assert_async().await;
        } else {
            assert!(matches!(
                client.stock_footprints(&minute_request).await,
                Err(Error::Validation(_))
            ));
            assert_eq!(minute.calls_async().await, 0);
            client
                .stock_footprints(&seconds_request)
                .await
                .expect("documented footprint timespan");
            seconds.assert_async().await;
        }
        let second_bars = server.mock_async(|when, then| {
            when.method(POST).path("/market-data/stocks/bars/list")
                .json_body(serde_json::json!({"symbols":["AAPL"],"category":"US_STOCK","timespan":"S5"}));
            then.status(200).json_body(serde_json::json!({"result":[]}));
        }).await;
        let query = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::S5)
            .build()
            .expect("fixture query");
        if region == Region::Us {
            assert!(matches!(
                client.stock_historical_bars(&symbol("AAPL"), &query).await,
                Err(Error::Validation(_))
            ));
            assert_eq!(second_bars.calls_async().await, 0);
        } else {
            client
                .stock_historical_bars(&symbol("AAPL"), &query)
                .await
                .expect("documented bar timespan");
            second_bars.assert_async().await;
        }
    }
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
            .selection()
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

#[test]
fn historical_bar_adjustments_and_individual_bounds_preserve_literal_wire_values() {
    let timestamp = Timestamp::from_millisecond(1_711_262_998_500).expect("fixture timestamp");
    for (adjustment, wire) in [
        (BarAdjustment::NoAdjustment, "NO_ADJ"),
        (BarAdjustment::Forward, "PRE_ADJ"),
        (BarAdjustment::Backward, "AFTER_ADJ"),
    ] {
        let start_only = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
            .start_time(timestamp)
            .adjust_type(adjustment)
            .build()
            .expect("fixture query");
        assert_eq!(
            serde_json::to_value(start_only).expect("fixture encoding"),
            serde_json::json!({"category":"US_STOCK","timespan":"D","start_time":1_711_262_998_500_i64,"adjust_type":wire})
        );
        let end_only = HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D)
            .end_time(timestamp)
            .build()
            .expect("fixture query");
        assert_eq!(
            serde_json::to_value(end_only).expect("fixture encoding"),
            serde_json::json!({"category":"US_STOCK","timespan":"D","end_time":1_711_262_998_500_i64})
        );
    }
}

#[test]
fn historical_minute_bar_paired_bounds_enforce_exact_180_day_limit() {
    let start = Timestamp::from_millisecond(1_704_067_200_123).expect("fixture start");
    let minute_limit =
        Timestamp::from_millisecond(start.as_millisecond() + 180 * 24 * 60 * 60 * 1000)
            .expect("fixture 180-day boundary");
    let minute_overrun =
        Timestamp::from_millisecond(minute_limit.as_millisecond() + 1).expect("fixture overrun");
    let one_day_overrun =
        Timestamp::from_millisecond(minute_limit.as_millisecond() + 24 * 60 * 60 * 1000)
            .expect("fixture 181-day overrun");
    for timespan in [
        BarTimespan::M1,
        BarTimespan::M5,
        BarTimespan::M15,
        BarTimespan::M30,
        BarTimespan::M60,
        BarTimespan::M120,
        BarTimespan::M240,
    ] {
        let builder =
            || HistoricalBarsQuery::builder(StockCategory::UsStock, timespan).start_time(start);
        assert!(
            builder().end_time(minute_limit).build().is_ok(),
            "{timespan:?}"
        );
        assert!(
            matches!(
                builder().end_time(minute_overrun).build(),
                Err(MarketDataRequestError::MinuteBarRange)
            ),
            "{timespan:?}"
        );
        assert!(
            matches!(
                builder().end_time(one_day_overrun).build(),
                Err(MarketDataRequestError::MinuteBarRange)
            ),
            "{timespan:?}"
        );
        assert!(builder().build().is_ok(), "one-sided {timespan:?}");
        assert!(
            HistoricalBarsQuery::builder(StockCategory::UsStock, timespan)
                .end_time(one_day_overrun)
                .build()
                .is_ok()
        );
    }
}

#[test]
fn historical_daily_bar_paired_bounds_enforce_calendar_anniversary_and_leap_clamping() {
    let leap_start: Timestamp = "2020-02-29T12:30:00.123Z"
        .parse()
        .expect("fixture leap-day start");
    let daily_limit: Timestamp = "2025-02-28T12:30:00.123Z"
        .parse()
        .expect("fixture clamped anniversary");
    let daily_overrun =
        Timestamp::from_millisecond(daily_limit.as_millisecond() + 1).expect("fixture overrun");
    let six_year_range: Timestamp = "2026-02-28T12:30:00.123Z"
        .parse()
        .expect("fixture 6-year overrun");
    let daily = || HistoricalBarsQuery::builder(StockCategory::UsStock, BarTimespan::D);
    assert!(
        daily()
            .start_time(leap_start)
            .end_time(daily_limit)
            .build()
            .is_ok()
    );
    assert!(matches!(
        daily()
            .start_time(leap_start)
            .end_time(daily_overrun)
            .build(),
        Err(MarketDataRequestError::DailyBarRange)
    ));
    assert!(matches!(
        daily()
            .start_time(leap_start)
            .end_time(six_year_range)
            .build(),
        Err(MarketDataRequestError::DailyBarRange)
    ));
    assert!(daily().start_time(leap_start).build().is_ok());
    assert!(daily().end_time(six_year_range).build().is_ok());

    let ordinary_start: Timestamp = "2024-01-01T00:00:00.123Z".parse().expect("fixture start");
    let ordinary_limit: Timestamp = "2029-01-01T00:00:00.123Z"
        .parse()
        .expect("fixture anniversary");
    assert!(
        daily()
            .start_time(ordinary_start)
            .end_time(ordinary_limit)
            .build()
            .is_ok()
    );
    let near_max_start: Timestamp = "9998-01-01T00:00:00Z"
        .parse()
        .expect("fixture near maximum");
    let near_max_end: Timestamp = "9999-06-01T00:00:00Z"
        .parse()
        .expect("fixture near maximum");
    assert!(
        daily()
            .start_time(near_max_start)
            .end_time(near_max_end)
            .build()
            .is_ok()
    );
    for timespan in [
        BarTimespan::S5,
        BarTimespan::S15,
        BarTimespan::W,
        BarTimespan::M,
        BarTimespan::Y,
    ] {
        assert!(
            HistoricalBarsQuery::builder(StockCategory::UsStock, timespan)
                .start_time(leap_start)
                .end_time(six_year_range)
                .build()
                .is_ok(),
            "no published paired bound for {timespan:?}"
        );
    }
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
    assert_eq!(
        response.result[0].result[0].trading_sessions,
        HistoricalBarSessions::Empty
    );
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
