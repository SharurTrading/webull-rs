// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Deliberately invoked, read-only AU market-data probe.
//!
//! Run `cargo run --example live_market_data --features live-tests --locked`.
//! Append `-- --stream` to test a short MQTT subscription and tear it down.
//! Credentials and an optional verified `WEBULL_ACCESS_TOKEN` are acquired by
//! the example through the environment before constructing the runtime.

use std::{env, io, process::ExitCode, time::Duration};

use webull_client::{
    Authentication, Client, Credentials, Endpoints, Environment, Error, Region,
    market_data::{
        BarTimespan, FootprintRequest, FootprintTimespan, HistoricalBarsQuery,
        HistoricalBarsRequest, QuoteRequest, SnapshotRequest, StockCategory, StockSymbol,
        TickRequest, TradingSession, TradingSessions,
    },
    market_stream::{
        MarketStreamEndpoint, MarketStreamEvent, MarketSubscribe, MarketSubscription,
        StreamDataType,
    },
};
use zeroize::Zeroizing;
mod test_support;

type ProbeError = Box<dyn std::error::Error>;

fn main() -> ExitCode {
    match setup_and_run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("market data probe failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn setup_and_run() -> Result<bool, ProbeError> {
    let stream = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [argument] if argument == "--stream" => true,
        _ => return Err(io::Error::other("usage: live_market_data [--stream]").into()),
    };
    if let Err(error) = dotenvy::dotenv()
        && !error.not_found()
    {
        return Err(io::Error::other("could not load .env; contents withheld").into());
    }
    let app_key = Zeroizing::new(
        env::var("WEBULL_KEY")
            .or_else(|_| env::var("WEBULL_APP_KEY"))
            .map_err(|_| io::Error::other("supply WEBULL_KEY or WEBULL_APP_KEY"))?,
    );
    let app_secret = Zeroizing::new(
        env::var("WEBULL_SECRET")
            .or_else(|_| env::var("WEBULL_APP_SECRET"))
            .map_err(|_| io::Error::other("supply WEBULL_SECRET or WEBULL_APP_SECRET"))?,
    );
    let endpoints = Endpoints::new(Region::Au, Environment::Production)?;
    let stream_endpoint = MarketStreamEndpoint::for_region(Region::Au, Environment::Production)?;
    let urls = if stream {
        vec![endpoints.api_base(), stream_endpoint.as_str()]
    } else {
        vec![endpoints.api_base()]
    };
    let resolver = test_support::resolve_before_runtime(&urls).map_err(io::Error::other)?;
    let mut builder = Client::builder(Credentials::new(&app_key, &app_secret)?, endpoints)
        .resolver(resolver)
        .token_wait_timeout(Duration::from_secs(30));
    if let Some(token) = test_support::caller_access_token().map_err(io::Error::other)? {
        builder = builder.existing_access_token(token.as_str());
    }
    let client = builder.build()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if let Authentication::Token(token) = runtime.block_on(client.authenticate())? {
        test_support::save_test_token(&token).map_err(io::Error::other)?;
    }
    runtime.block_on(probe(&client, stream))
}

fn report<T>(name: &str, result: Result<T, Error>, count: impl FnOnce(T) -> usize) -> bool {
    match result {
        Ok(data) => {
            println!("{name}: received {} rows or records", count(data));
            true
        }
        Err(error) => {
            if error.error_code() == Some("MARKET_DATA_NOT_SUBSCRIBED") {
                eprintln!("{name}: OpenAPI market data entitlement is unavailable");
            } else {
                eprintln!("{name}: {error}");
            }
            false
        }
    }
}

async fn probe(client: &Client, stream: bool) -> Result<bool, ProbeError> {
    let symbol = StockSymbol::new("AAPL")?;
    let category = StockCategory::UsStock;
    let sessions = TradingSessions::new(&[
        TradingSession::Pre,
        TradingSession::Rth,
        TradingSession::Ath,
    ])?;
    let snapshots = SnapshotRequest::new(vec![symbol.clone()], category)?.with_extended_hours(true);
    let ticks = TickRequest::new(symbol.clone(), category, sessions.clone()).with_count(5)?;
    let quotes = QuoteRequest::new(symbol.clone(), category, 1)?;
    let footprints = FootprintRequest::builder(vec![symbol.clone()], FootprintTimespan::M1)
        .count(2)
        .trading_sessions(sessions)
        .build()?;
    let bars = HistoricalBarsQuery::builder(category, BarTimespan::D)
        .count(2)
        .build()?;
    let batch = HistoricalBarsRequest::new(
        vec![symbol.clone(), StockSymbol::new("MSFT")?],
        bars.clone(),
    )?;

    let mut success = report(
        "snapshot",
        client.stock_snapshots(&snapshots).await,
        |rows| rows.len(),
    );
    success &= report("tick", client.stock_ticks(&ticks).await, |row| {
        row.result.len()
    });
    success &= report("quotes", client.stock_quotes(&quotes).await, |row| {
        row.asks.len() + row.bids.len()
    });
    success &= report(
        "footprint",
        client.stock_footprints(&footprints).await,
        |rows| rows.len(),
    );
    success &= report(
        "single history",
        client.stock_historical_bars(&symbol, &bars).await,
        |row| row.result.len(),
    );
    success &= report(
        "batch history",
        client.stock_historical_bars_batch(&batch).await,
        |row| row.result.len(),
    );
    if stream {
        success &= Box::pin(probe_stream(client, category, symbol)).await?;
    }
    Ok(success)
}

async fn probe_stream(
    client: &Client,
    category: StockCategory,
    symbol: StockSymbol,
) -> Result<bool, ProbeError> {
    let selection = MarketSubscription::new(
        category,
        vec![symbol],
        vec![
            StreamDataType::Quote,
            StreamDataType::Snapshot,
            StreamDataType::Tick,
        ],
    )?;
    let subscription = MarketSubscribe::new(selection, true).with_depth(1)?;
    let mut stream = client.connect_market_stream().await?;
    if let Err(error) = stream.subscribe(&subscription).await {
        let shutdown = stream.shutdown().await;
        if let Err(shutdown_error) = shutdown {
            eprintln!("stream cleanup: {shutdown_error}");
        }
        return Err(error.into());
    }
    let mut kinds = [false; 3];
    let observed = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(record) = stream.next_event().await? {
            match record.event {
                MarketStreamEvent::Quote(_) => kinds[0] = true,
                MarketStreamEvent::Snapshot(_) => kinds[1] = true,
                MarketStreamEvent::Tick(_) => kinds[2] = true,
                _ => {}
            }
            if kinds.iter().all(|seen| *seen) {
                return Ok::<_, webull_client::market_stream::MarketStreamError>(true);
            }
        }
        Ok(false)
    })
    .await;
    let unsubscribed = stream.unsubscribe_all().await;
    let shutdown = stream.shutdown().await;
    while stream.next_event().await?.is_some() {}
    if let Ok(Err(error)) = observed {
        return Err(error.into());
    }
    unsubscribed?;
    shutdown?;
    println!(
        "stream: subscribed and cleaned up; quote={}, snapshot={}, tick={}",
        kinds[0], kinds[1], kinds[2]
    );
    match observed {
        Ok(Ok(true)) => Ok(true),
        Ok(Ok(false)) | Err(_) => {
            eprintln!(
                "stream: some subscribed event types were not observed before the probe ended"
            );
            Ok(false)
        }
        Ok(Err(error)) => Err(error.into()),
    }
}
