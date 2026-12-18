// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Credential-free AU market streaming contract against a local WebSocket
//! broker and signed HTTP subscription fixtures.

use aws_lc_rs::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use httpmock::prelude::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use webull_client::{
    Client, Credentials, Decimal, Endpoints, Environment, Region,
    market_data::{StockCategory, StockSymbol},
    market_stream::{
        MarketStream, MarketStreamEndpoint, MarketStreamError, MarketStreamEvent, MarketSubscribe,
        MarketSubscription, StreamDataType,
    },
};

async fn client(server: &MockServer) -> Client {
    client_at(
        server,
        Endpoints::custom(&server.base_url())
            .unwrap_or_else(|error| panic!("fixture endpoint: {error}")),
    )
    .await
}

async fn client_at(server: &MockServer, endpoints: Endpoints) -> Client {
    let client = Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials: {error}")),
        endpoints,
    )
    .build()
    .unwrap_or_else(|error| panic!("fixture client: {error}"));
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
        .unwrap_or_else(|error| panic!("fixture authentication: {error}"));
    config.assert_async().await;
    client
}

#[tokio::test]
async fn eu_streaming_requires_us_stock_category_before_dispatch() {
    let http = MockServer::start_async().await;
    let client = client_at(
        &http,
        Endpoints::custom_for_region(Region::Eu, Environment::Production, &http.base_url())
            .expect("fixture EU endpoint"),
    )
    .await;
    let (listener, endpoint) = listener().await;
    let (stream, mut socket) = tokio::join!(
        client.connect_market_stream_at(&endpoint),
        server_upgrade(&listener, 0)
    );
    let mut stream = stream.expect("fixture stream");
    let select = |category| {
        MarketSubscription::new(
            category,
            vec![StockSymbol::new("AAPL").expect("fixture symbol")],
            vec![StreamDataType::Tick],
        )
        .expect("fixture selection")
    };
    let unwanted = http
        .mock_async(|when, then| {
            when.method(POST)
                .path_prefix("/market-data/streaming/")
                .body_includes("US_ETF");
            then.status(500);
        })
        .await;
    let etf = select(StockCategory::UsEtf);
    assert!(
        matches!(stream.subscribe(&MarketSubscribe::new(etf.clone(), false)).await, Err(MarketStreamError::Client(source)) if matches!(*source, webull_client::Error::Validation(webull_client::ValidationError::UnsupportedRegionalCapability { region: Region::Eu, .. })))
    );
    assert!(
        matches!(stream.unsubscribe(&etf).await, Err(MarketStreamError::Client(source)) if matches!(*source, webull_client::Error::Validation(webull_client::ValidationError::UnsupportedRegionalCapability { region: Region::Eu, .. })))
    );
    assert_eq!(unwanted.calls_async().await, 0);
    let id = stream.session_id().to_owned();
    let subscribe = http.mock_async(|when, then| {
        when.method(POST).path("/market-data/streaming/subscribe").header("x-version", "v3")
            .json_body(serde_json::json!({"session_id": id, "symbols":["AAPL"], "category":"US_STOCK", "sub_types":["TICK"], "grab":"false"}));
        then.status(200);
    }).await;
    stream
        .subscribe(&MarketSubscribe::new(select(StockCategory::UsStock), false))
        .await
        .expect("documented EU stock stream");
    subscribe.assert_async().await;
    let closing = async { stream.shutdown().await };
    let server = async {
        assert_eq!(read_client(&mut socket).await, (2, vec![0xe0, 0]));
        assert_eq!(read_client(&mut socket).await, (8, vec![3, 232]));
        write_server(&mut socket, 0x88, &[3, 232]).await;
    };
    let (result, ()) = tokio::join!(closing, server);
    result.expect("fixture shutdown");
}

async fn listener() -> (TcpListener, MarketStreamEndpoint) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|error| panic!("fixture listener: {error}"));
    let endpoint = MarketStreamEndpoint::custom(&format!(
        "ws://{}/mqtt",
        listener
            .local_addr()
            .unwrap_or_else(|error| panic!("fixture address: {error}"))
    ))
    .unwrap_or_else(|error| panic!("fixture stream endpoint: {error}"));
    (listener, endpoint)
}

async fn read_upgrade_request(listener: &TcpListener) -> (TcpStream, String) {
    let (mut socket, _) = listener
        .accept()
        .await
        .unwrap_or_else(|error| panic!("fixture accept: {error}"));
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        request.push(
            socket
                .read_u8()
                .await
                .unwrap_or_else(|error| panic!("fixture handshake: {error}")),
        );
    }
    let request =
        String::from_utf8(request).unwrap_or_else(|error| panic!("fixture handshake: {error}"));
    assert!(request.starts_with("GET /mqtt HTTP/1.1\r\n"));
    assert!(request.contains("Sec-WebSocket-Protocol: mqtt\r\n"));
    let key = request
        .lines()
        .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
        .unwrap_or_else(|| panic!("fixture key missing"));
    let challenge = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let accept = STANDARD.encode(digest(&SHA1_FOR_LEGACY_USE_ONLY, challenge.as_bytes()).as_ref());
    (socket, accept)
}

async fn finish_upgrade(socket: &mut TcpStream, accept: &str) {
    socket.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: mqtt\r\n\r\n").as_bytes()).await.unwrap_or_else(|error| panic!("fixture upgrade: {error}"));
}

async fn server_upgrade(listener: &TcpListener, code: u8) -> TcpStream {
    let (mut socket, accept) = read_upgrade_request(listener).await;
    finish_upgrade(&mut socket, &accept).await;
    let (opcode, packet) = read_client(&mut socket).await;
    assert_eq!(opcode, 2);
    assert_eq!(packet[0], 0x10);
    assert_eq!(
        &packet[2..12],
        &[0, 4, b'M', b'Q', b'T', b'T', 4, 0xc2, 0, 60]
    );
    assert_eq!(&packet[12..14], &[0, 36]);
    assert_eq!(&packet[50..52], &[0, 13]);
    assert_eq!(&packet[52..65], b"synthetic-key");
    assert_eq!(&packet[65..], &[0, 1, b'0']);
    write_server(&mut socket, 0x82, &[0x20, 2, 0, code]).await;
    socket
}

async fn read_client(socket: &mut TcpStream) -> (u8, Vec<u8>) {
    let first = socket
        .read_u8()
        .await
        .unwrap_or_else(|error| panic!("fixture frame: {error}"));
    let second = socket
        .read_u8()
        .await
        .unwrap_or_else(|error| panic!("fixture frame: {error}"));
    assert_ne!(second & 0x80, 0);
    let length = match second & 127 {
        length @ 0..=125 => usize::from(length),
        126 => usize::from(
            socket
                .read_u16()
                .await
                .unwrap_or_else(|error| panic!("fixture length: {error}")),
        ),
        _ => usize::try_from(
            socket
                .read_u64()
                .await
                .unwrap_or_else(|error| panic!("fixture length: {error}")),
        )
        .unwrap_or_else(|error| panic!("fixture length: {error}")),
    };
    let mut mask = [0_u8; 4];
    socket
        .read_exact(&mut mask)
        .await
        .unwrap_or_else(|error| panic!("fixture mask: {error}"));
    let mut payload = vec![0; length];
    socket
        .read_exact(&mut payload)
        .await
        .unwrap_or_else(|error| panic!("fixture data: {error}"));
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[index % 4];
    }
    (first & 15, payload)
}

async fn write_server(socket: &mut TcpStream, header: u8, payload: &[u8]) {
    let mut bytes = vec![header];
    if payload.len() <= 125 {
        bytes.push(
            u8::try_from(payload.len()).unwrap_or_else(|error| panic!("fixture length: {error}")),
        );
    } else {
        bytes.push(126);
        bytes.extend_from_slice(
            &u16::try_from(payload.len())
                .unwrap_or_else(|error| panic!("fixture length: {error}"))
                .to_be_bytes(),
        );
    }
    bytes.extend_from_slice(payload);
    socket
        .write_all(&bytes)
        .await
        .unwrap_or_else(|error| panic!("fixture send: {error}"));
}

async fn read_http(listener: &TcpListener) -> (TcpStream, String) {
    let (mut socket, _) = listener.accept().await.expect("HTTP fixture accept");
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        headers.push(socket.read_u8().await.expect("HTTP fixture header"));
    }
    let headers = String::from_utf8(headers).expect("HTTP fixture UTF-8");
    let length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().expect("fixture body length"))
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    socket
        .read_exact(&mut body)
        .await
        .expect("HTTP fixture body");
    (socket, headers)
}

async fn answer_http(socket: &mut TcpStream, status: &str, body: &str) {
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .expect("HTTP fixture response");
}

async fn canceled_dispatched_subscription() -> (TcpListener, MarketStream, TcpStream, TcpStream) {
    let http = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("HTTP fixture");
    let client = Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret").expect("fixture credentials"),
        Endpoints::custom(&format!(
            "http://{}",
            http.local_addr().expect("fixture address")
        ))
        .expect("fixture endpoint"),
    )
    .build()
    .expect("fixture client");
    let (listener, endpoint) = listener().await;
    let session = async {
        client.authenticate().await.expect("fixture authentication");
        client
            .connect_market_stream_at(&endpoint)
            .await
            .expect("fixture stream")
    };
    let server = async {
        let (mut request, headers) = read_http(&http).await;
        assert!(headers.starts_with("GET /openapi/config "));
        answer_http(&mut request, "200 OK", r#"{"token_check_enabled":false}"#).await;
        server_upgrade(&listener, 0).await
    };
    let (mut stream, broker) = tokio::join!(session, server);
    let request = MarketSubscribe::new(
        MarketSubscription::new(
            StockCategory::UsStock,
            vec![StockSymbol::new("AAPL").expect("fixture symbol")],
            vec![StreamDataType::Tick],
        )
        .expect("fixture selection"),
        false,
    );
    let mut subscribe = Box::pin(stream.subscribe(&request));
    let (delayed, headers) = tokio::select! {
        request = read_http(&http) => request,
        outcome = &mut subscribe => panic!("subscribe completed without fixture reply: {outcome:?}"),
    };
    assert!(headers.starts_with("POST /market-data/streaming/subscribe "));
    drop(subscribe);
    (http, stream, broker, delayed)
}

#[tokio::test]
async fn canceled_sent_control_blocks_subsequent_controls_until_observed() {
    let (http, mut stream, mut broker, mut delayed) = canceled_dispatched_subscription().await;
    let mut subsequent = Box::pin(stream.unsubscribe_all());
    assert!(matches!(
        futures_util::poll!(subsequent.as_mut()),
        std::task::Poll::Ready(Err(MarketStreamError::ControlPending {
            operation: "market_stream_subscribe"
        }))
    ));
    drop(subsequent);
    // The late HTTP result and a market event belong to the original connection.
    write_server(&mut broker, 0x82, &publish(0x30, "echo", None, &[])).await;
    answer_http(&mut delayed, "200 OK", "").await;
    let record = stream
        .next_event()
        .await
        .expect("fixture event")
        .expect("record");
    assert!(matches!(record.event, MarketStreamEvent::Echo));
    let outcome = stream
        .resolve_control()
        .await
        .expect("resolve retained control")
        .expect("control outcome");
    assert_eq!(outcome.session_id, stream.session_id());
    assert_eq!(outcome.operation, "market_stream_subscribe");
    assert!(outcome.result.is_ok());
    assert!(
        stream
            .resolve_control()
            .await
            .expect("no control remains")
            .is_none()
    );
    let unsubscribe = async { stream.unsubscribe_all().await };
    let reply = async {
        let (mut socket, headers) = read_http(&http).await;
        assert!(headers.starts_with("POST /market-data/streaming/unsubscribe "));
        answer_http(&mut socket, "200 OK", "").await;
    };
    let (result, ()) = tokio::join!(unsubscribe, reply);
    assert!(result.is_ok());
}

#[tokio::test]
async fn dispatched_control_retains_late_http_result_after_tcp_loss_and_prefix() {
    let (_http, mut stream, mut broker, mut delayed) = canceled_dispatched_subscription().await;
    let session_id = stream.session_id().to_owned();
    let mut packets = publish(0x30, "echo", None, &[]);
    packets.extend(publish(0x30, "echo", None, &[]));
    write_server(&mut broker, 0x82, &packets).await;
    // A bare TCP EOF, without a WebSocket Close, while the already-sent
    // subscription is still awaiting its independent HTTP response.
    drop(broker);
    for sequence in 1..=2 {
        let record = stream
            .next_event()
            .await
            .expect("fixture prefix")
            .expect("record");
        assert_eq!(record.session_id, session_id);
        assert_eq!(record.sequence, sequence);
        assert!(matches!(record.event, MarketStreamEvent::Echo));
    }
    assert!(matches!(
        stream.next_event().await,
        Err(MarketStreamError::TransportLost)
    ));
    assert_eq!(stream.diagnostics().accepted, 2);
    assert_eq!(stream.diagnostics().delivered, 2);
    let mut pending = Box::pin(stream.resolve_control());
    assert!(futures_util::poll!(pending.as_mut()).is_pending());
    drop(pending);
    // The provider acknowledged the original operation after the socket
    // failed. Retain both that HTTP evidence and the session interruption.
    answer_http(&mut delayed, "200 OK", "").await;
    let outcome = stream
        .resolve_control()
        .await
        .expect("resolve original control")
        .expect("control outcome");
    assert_eq!(outcome.session_id, session_id);
    assert_eq!(outcome.operation, "market_stream_subscribe");
    assert!(matches!(
        outcome.result,
        Err(MarketStreamError::SubscriptionInterrupted {
            operation: "market_stream_subscribe",
            http_result: Ok(()),
        })
    ));
    assert!(
        stream
            .resolve_control()
            .await
            .expect("outcome consumed")
            .is_none()
    );
    assert!(
        stream
            .next_event()
            .await
            .expect("generation drained")
            .is_none()
    );
}

#[tokio::test]
async fn peer_empty_close_is_distinct_from_tcp_eof_and_is_acknowledged() {
    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let (stream, mut socket) = tokio::join!(
        client.connect_market_stream_at(&endpoint),
        server_upgrade(&listener, 0)
    );
    let mut stream = stream.expect("fixture stream");
    write_server(&mut socket, 0x82, &publish(0x30, "echo", None, &[])).await;
    write_server(&mut socket, 0x88, &[]).await;
    let first = stream
        .next_event()
        .await
        .expect("fixture echo")
        .expect("record");
    assert!(matches!(first.event, MarketStreamEvent::Echo));
    let outcome = stream.next_event().await.expect_err("peer closure");
    assert!(matches!(outcome, MarketStreamError::PeerClosedWithoutCode));
    assert_eq!(read_client(&mut socket).await, (8, vec![]));
    assert!(stream.next_event().await.expect("drained").is_none());
}

#[tokio::test]
async fn ambiguous_control_seals_generation_without_discarding_market_records() {
    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let (stream, mut socket) = tokio::join!(
        client.connect_market_stream_at(&endpoint),
        server_upgrade(&listener, 0)
    );
    let mut stream = stream.expect("fixture stream");
    let ambiguous = http
        .mock_async(|when, then| {
            when.method(POST).path("/market-data/streaming/unsubscribe");
            then.status(500)
                .json_body(serde_json::json!({"error_code": "SYSTEM_ERROR"}));
        })
        .await;
    let outcome = stream
        .unsubscribe_all()
        .await
        .expect_err("unknown control outcome");
    assert!(
        matches!(outcome, MarketStreamError::ControlAmbiguous { operation: "market_stream_unsubscribe_all", source } if matches!(*source, webull_client::Error::Http {status: 500, ..}))
    );
    assert!(matches!(
        stream.unsubscribe_all().await,
        Err(MarketStreamError::ControlUncertain {
            operation: "market_stream_unsubscribe_all"
        })
    ));
    ambiguous.assert_async().await;
    write_server(&mut socket, 0x82, &publish(0x30, "echo", None, &[])).await;
    let record = stream
        .next_event()
        .await
        .expect("fixture event")
        .expect("record");
    assert!(matches!(record.event, MarketStreamEvent::Echo));
    let closing = async { stream.shutdown().await };
    let server = async {
        assert_eq!(read_client(&mut socket).await, (2, vec![0xe0, 0]));
        assert_eq!(read_client(&mut socket).await, (8, vec![3, 232]));
        write_server(&mut socket, 0x88, &[3, 232]).await;
    };
    let (shutdown, ()) = tokio::join!(closing, server);
    assert!(matches!(
        shutdown,
        Err(MarketStreamError::ControlUncertain {
            operation: "market_stream_unsubscribe_all"
        })
    ));
}

#[tokio::test]
async fn queued_control_cannot_send_after_socket_loss_and_refunds_admission() {
    queued_control_during_retirement(false).await;
}

#[tokio::test]
async fn queued_control_cannot_send_after_shutdown_request_and_refunds_admission() {
    queued_control_during_retirement(true).await;
}

async fn queued_control_during_retirement(shutdown: bool) {
    use std::time::Duration;
    use webull_client::{RateLimit, RateLimitConfig, RateLimitKind, RateLimiter};

    let http = MockServer::start_async().await;
    let limiter =
        RateLimiter::new(RateLimitConfig::default().with_market_streaming(
            RateLimit::new(1, Duration::from_secs(60)).expect("fixture rate"),
        ));
    let client = Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret").expect("fixture credentials"),
        Endpoints::custom(&http.base_url()).expect("fixture endpoint"),
    )
    .rate_limiter(limiter.clone())
    .build()
    .expect("fixture client");
    let config = http
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(serde_json::json!({"token_check_enabled": false}));
        })
        .await;
    client.authenticate().await.expect("fixture auth");
    config.assert_async().await;
    let unwanted = http
        .mock_async(|when, then| {
            when.method(POST).path("/market-data/streaming/unsubscribe");
            then.status(200);
        })
        .await;
    let (listener, endpoint) = listener().await;
    let (stream, mut socket) = tokio::join!(
        client.connect_market_stream_at(&endpoint),
        server_upgrade(&listener, 0)
    );
    let mut stream = stream.expect("fixture stream");
    limiter
        .try_acquire(RateLimitKind::MarketStreaming)
        .expect("fixture consumes rate slot");
    let mut queued = Box::pin(stream.unsubscribe_all());
    assert!(futures_util::poll!(queued.as_mut()).is_pending());
    drop(queued);
    if shutdown {
        let closing = async { stream.shutdown().await };
        let server = async {
            assert_eq!(read_client(&mut socket).await, (2, vec![0xe0, 0]));
            assert_eq!(read_client(&mut socket).await, (8, vec![3, 232]));
            write_server(&mut socket, 0x88, &[3, 232]).await;
        };
        let (result, ()) = tokio::join!(closing, server);
        result.expect("clean shutdown");
    } else {
        write_server(&mut socket, 0x88, &[]).await;
        assert!(matches!(
            stream.next_event().await,
            Err(MarketStreamError::PeerClosedWithoutCode)
        ));
        assert_eq!(read_client(&mut socket).await, (8, vec![]));
    }
    let outcome = stream
        .resolve_control()
        .await
        .expect("resolve control")
        .expect("retained control");
    if shutdown {
        assert!(
            matches!(&outcome.result, Err(MarketStreamError::Client(source)) if matches!(source.as_ref(), webull_client::Error::StreamGenerationClosed)),
            "{outcome:?}"
        );
    } else {
        assert!(
            matches!(&outcome.result, Err(MarketStreamError::SubscriptionInterrupted { operation: "market_stream_unsubscribe_all", http_result: Err(source) }) if matches!(source.as_ref(), webull_client::Error::StreamGenerationClosed)),
            "{outcome:?}"
        );
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(60)).await;
    limiter
        .try_acquire(RateLimitKind::MarketStreaming)
        .expect("closed control refunded admission");
    assert_eq!(unwanted.calls_async().await, 0);
}

#[tokio::test]
async fn shutdown_waits_for_peer_close_and_accepts_in_flight_records() {
    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let (stream, mut socket) = tokio::join!(
        client.connect_market_stream_at(&endpoint),
        server_upgrade(&listener, 0)
    );
    let mut stream = stream.expect("fixture stream");
    let mut shutdown = Box::pin(stream.shutdown());
    tokio::select! {
        frames = async {
            assert_eq!(read_client(&mut socket).await, (2, vec![0xe0, 0]));
            assert_eq!(read_client(&mut socket).await, (8, vec![3, 232]));
        } => frames,
        result = &mut shutdown => panic!("shutdown completed before peer Close: {result:?}"),
    }
    write_server(&mut socket, 0x82, &publish(0x30, "echo", None, &[])).await;
    assert!(futures_util::poll!(shutdown.as_mut()).is_pending());
    // Canceling the local wait retains the closing handshake and accepted data.
    drop(shutdown);
    write_server(&mut socket, 0x88, &[3, 232]).await;
    stream.shutdown().await.expect("normal peer Close");
    let record = stream
        .next_event()
        .await
        .expect("fixture drain")
        .expect("accepted before peer close");
    assert!(matches!(record.event, MarketStreamEvent::Echo));
    assert!(stream.next_event().await.expect("close complete").is_none());
}

fn field(tag: u8, value: &[u8]) -> Vec<u8> {
    assert!(value.len() <= 127);
    let mut bytes = vec![
        tag * 8 + 2,
        u8::try_from(value.len()).unwrap_or_else(|error| panic!("fixture length: {error}")),
    ];
    bytes.extend_from_slice(value);
    bytes
}

fn basic() -> Vec<u8> {
    let mut basic = field(1, b"AAPL");
    basic.extend(field(2, b"913256135"));
    basic.extend(field(3, b"1640688000123"));
    basic.extend(field(4, b"RTH"));
    field(1, &basic)
}

fn publish(header: u8, topic: &str, packet_id: Option<u16>, payload: &[u8]) -> Vec<u8> {
    let length = 2 + topic.len() + packet_id.map_or(0, |_| 2) + payload.len();
    assert!(length < 128);
    let mut packet = vec![
        header,
        u8::try_from(length).unwrap_or_else(|error| panic!("fixture length: {error}")),
    ];
    packet.extend_from_slice(
        &u16::try_from(topic.len())
            .unwrap_or_else(|error| panic!("fixture topic: {error}"))
            .to_be_bytes(),
    );
    packet.extend_from_slice(topic.as_bytes());
    if let Some(id) = packet_id {
        packet.extend_from_slice(&id.to_be_bytes());
    }
    packet.extend_from_slice(payload);
    packet
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one end-to-end fixture pins the causal sequence of connect, HTTP subscription, layered fragments, acknowledgments, and shutdown"
)]
async fn subscription_routes_and_fragmented_ordered_events_preserve_generation_and_financial_fields()
 {
    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let mut socket = server_upgrade(&listener, 0).await;
        // Fragment a snapshot across two WS frames, interleave WS ping, then
        // provide a second MQTT packet on the continuation frame.
        let mut snapshot = basic();
        snapshot.extend(field(3, b"100.1234567890123456789012345"));
        snapshot.extend(field(8, b"123.5"));
        let mut packets = publish(0x31, "snapshot", None, &snapshot);
        let split = packets.len() / 2;
        let mut tick = basic();
        tick.extend(field(2, b"1640688000123"));
        tick.extend(field(3, b"101.01"));
        tick.extend(field(4, b"0.125"));
        tick.extend(field(5, b"N"));
        packets.extend(publish(0x32, "tick", Some(1), &tick));
        write_server(&mut socket, 0x02, &packets[..split]).await;
        write_server(&mut socket, 0x89, b"ping").await;
        write_server(&mut socket, 0x80, &packets[split..]).await;
        assert_eq!(read_client(&mut socket).await, (10, b"ping".to_vec()));
        assert_eq!(read_client(&mut socket).await, (2, vec![0x40, 2, 0, 1]));
        let mut quote = basic();
        let mut level = field(1, b"101.10");
        level.extend(field(2, b"9.5"));
        let mut order = field(1, b"000MPID");
        order.extend(field(2, b"2.5"));
        level.extend(field(3, &order));
        let mut broker = field(1, b"000BKR");
        broker.extend(field(2, b"Fixture broker"));
        level.extend(field(4, &broker));
        quote.extend(field(2, &level));
        write_server(&mut socket, 0x82, &publish(0x30, "quote", None, &quote)).await;
        assert_eq!(read_client(&mut socket).await, (2, vec![0xe0, 0]));
        assert_eq!(read_client(&mut socket).await, (8, vec![3, 232]));
        write_server(&mut socket, 0x88, &[3, 232]).await;
    };
    let session = async {
        let mut stream = client
            .connect_market_stream_at(&endpoint)
            .await
            .unwrap_or_else(|error| panic!("fixture connect: {error}"));
        let id = stream.session_id().to_owned();
        let subscribe_http = http.mock_async(|when, then| {
            when.method(POST).path("/market-data/streaming/subscribe").header("x-version", "v3").header_exists("x-signature").json_body(serde_json::json!({"session_id": id, "symbols":["AAPL"], "category":"US_STOCK", "sub_types":["QUOTE","SNAPSHOT","TICK"], "grab":"true", "depth":"50", "overnight_required":true}));
            then.status(200);
        }).await;
        let selected = MarketSubscription::new(
            StockCategory::UsStock,
            vec![
                StockSymbol::new("AAPL").unwrap_or_else(|error| panic!("fixture symbol: {error}")),
            ],
            vec![
                StreamDataType::Quote,
                StreamDataType::Snapshot,
                StreamDataType::Tick,
            ],
        )
        .unwrap_or_else(|error| panic!("fixture subscription: {error}"));
        let request = MarketSubscribe::new(selected.clone(), true)
            .with_depth(50)
            .unwrap_or_else(|error| panic!("fixture depth: {error}"))
            .with_overnight(true)
            .unwrap_or_else(|error| panic!("fixture overnight: {error}"));
        stream
            .subscribe(&request)
            .await
            .unwrap_or_else(|error| panic!("fixture subscribe: {error}"));
        subscribe_http.assert_async().await;
        let first = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture event: {error}"))
            .unwrap_or_else(|| panic!("snapshot missing"));
        assert_eq!(first.session_id, id);
        assert_eq!(first.sequence, 1);
        assert!(first.retained);
        let MarketStreamEvent::Snapshot(snapshot) = first.event else {
            panic!("unexpected event");
        };
        assert_eq!(
            snapshot.price,
            Some(
                Decimal::from_str_exact("100.1234567890123456789012345")
                    .unwrap_or_else(|error| panic!("fixture decimal: {error}"))
            )
        );
        assert_eq!(snapshot.basic.timestamp.as_millisecond(), 1_640_688_000_123);
        assert_eq!(snapshot.basic.symbol.as_str(), "AAPL");
        let second = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture event: {error}"))
            .unwrap_or_else(|| panic!("tick missing"));
        assert_eq!(second.sequence, 2);
        assert_eq!(second.qos, 1);
        let MarketStreamEvent::Tick(tick) = second.event else {
            panic!("unexpected event");
        };
        assert_eq!(
            tick.volume,
            Some(
                Decimal::from_str_exact("0.125")
                    .unwrap_or_else(|error| panic!("fixture decimal: {error}"))
            )
        );
        let third = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture event: {error}"))
            .unwrap_or_else(|| panic!("quote missing"));
        assert_eq!(third.sequence, 3);
        let MarketStreamEvent::Quote(quote) = third.event else {
            panic!("unexpected event");
        };
        assert_eq!(
            quote.asks[0].orders[0]
                .mpid
                .as_ref()
                .map(webull_client::market_data::MarketParticipantId::as_str),
            Some("000MPID")
        );
        assert_eq!(
            quote.asks[0].brokers[0]
                .bid
                .as_ref()
                .map(webull_client::market_data::BrokerId::as_str),
            Some("000BKR")
        );
        let unsubscribe_http = http.mock_async(|when, then| {
            when.method(POST).path("/market-data/streaming/unsubscribe").json_body(serde_json::json!({"session_id":id,"symbols":["AAPL"],"category":"US_STOCK","sub_types":["QUOTE","SNAPSHOT","TICK"],"unsubscribe_all":false})); then.status(200);
        }).await;
        stream
            .unsubscribe(&selected)
            .await
            .unwrap_or_else(|error| panic!("fixture unsubscribe: {error}"));
        unsubscribe_http.assert_async().await;
        let all_http = http
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/market-data/streaming/unsubscribe")
                    .json_body(serde_json::json!({"session_id":id,"unsubscribe_all":true}));
                then.status(200);
            })
            .await;
        stream
            .unsubscribe_all()
            .await
            .unwrap_or_else(|error| panic!("fixture unsubscribe all: {error}"));
        all_http.assert_async().await;
        assert_eq!(stream.diagnostics().delivered, 3);
        assert_eq!(stream.diagnostics().accepted, 3);
        stream
            .shutdown()
            .await
            .unwrap_or_else(|error| panic!("fixture shutdown: {error}"));
        assert!(
            stream
                .next_event()
                .await
                .unwrap_or_else(|error| panic!("fixture drain: {error}"))
                .is_none()
        );
    };
    tokio::join!(fixture, session);
}

#[tokio::test]
async fn malformed_financial_record_is_reported_after_accepted_prefix() {
    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let mut socket = server_upgrade(&listener, 0).await;
        let mut tick = basic();
        tick.extend(field(3, b"0.00000000000000000000000000001"));
        let mut packets = publish(0x30, "echo", None, &[]);
        packets.extend(publish(0x30, "tick", None, &tick));
        write_server(&mut socket, 0x82, &packets).await;
    };
    let session = async {
        let mut stream = client
            .connect_market_stream_at(&endpoint)
            .await
            .unwrap_or_else(|error| panic!("fixture connect: {error}"));
        let record = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture prefix: {error}"))
            .unwrap_or_else(|| panic!("echo absent"));
        assert!(matches!(record.event, MarketStreamEvent::Echo));
        assert!(matches!(
            stream.next_event().await,
            Err(MarketStreamError::MalformedPayload { field: "price" })
        ));
        assert_eq!(stream.diagnostics().accepted, 1);
        assert!(
            stream
                .next_event()
                .await
                .unwrap_or_else(|error| panic!("fixture close: {error}"))
                .is_none()
        );
    };
    tokio::join!(fixture, session);
}

#[tokio::test]
async fn provider_connection_limit_is_observed_across_client_clones() {
    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let _socket = server_upgrade(&listener, 105).await;
    };
    let session = async {
        assert!(matches!(
            client.connect_market_stream_at(&endpoint).await,
            Err(MarketStreamError::ConnectionRejected { code: 105, .. })
        ));
        assert!(matches!(
            client.clone().connect_market_stream_at(&endpoint).await,
            Err(MarketStreamError::ConnectionLimit { .. })
        ));
    };
    tokio::join!(fixture, session);
}

#[tokio::test]
async fn delayed_connection_cannot_send_mqtt_connect_inside_new_provider_cooldown() {
    use std::time::Duration;

    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let delayed = client.connect_market_stream_at(&endpoint);
    tokio::pin!(delayed);
    let (mut delayed_socket, accept) = tokio::select! {
        request = read_upgrade_request(&listener) => request,
        outcome = &mut delayed => panic!("connection ended before its deferred upgrade: {:?}", outcome.err()),
    };
    // A different lease is admitted during A's unauthenticated handshake and
    // installs explicit provider cooldown evidence before A is released.
    let clone = client.clone();
    let (rejected, _socket) = tokio::join!(
        clone.connect_market_stream_at(&endpoint),
        server_upgrade(&listener, 105)
    );
    assert!(matches!(
        rejected,
        Err(MarketStreamError::ConnectionRejected { code: 105, .. })
    ));
    finish_upgrade(&mut delayed_socket, &accept).await;
    let no_connect = async {
        let mut byte = [0; 1];
        let read = tokio::time::timeout(Duration::from_secs(5), delayed_socket.read(&mut byte))
            .await
            .expect("refused connection must close promptly")
            .expect("fixture reads socket");
        assert_eq!(
            read, 0,
            "reserved connection must not submit MQTT CONNECT inside cooldown"
        );
    };
    let (outcome, ()) = tokio::join!(delayed, no_connect);
    assert!(
        matches!(outcome, Err(MarketStreamError::ConnectionLimit { retry_after: Some(delay) }) if !delay.is_zero() && delay <= Duration::from_secs(60))
    );
}

#[tokio::test]
async fn delayed_connect_is_bound_to_original_auth_generation_and_refunds_unsent_slots() {
    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    // Five superseded reservations would exhaust the documented limit if
    // any unsent attempt incorrectly entered the post-disconnect retention.
    for _ in 0..5 {
        let pending = client.connect_market_stream_at(&endpoint);
        tokio::pin!(pending);
        let (mut socket, accept) = tokio::select! {
            request = read_upgrade_request(&listener) => request,
            outcome = &mut pending => panic!("connection ended before its deferred upgrade: {:?}", outcome.err()),
        };
        client.clear_access_token();
        client
            .authenticate()
            .await
            .expect("fixture renewed authority");
        finish_upgrade(&mut socket, &accept).await;
        let no_connect = async {
            let mut byte = [0; 1];
            let read =
                tokio::time::timeout(std::time::Duration::from_secs(5), socket.read(&mut byte))
                    .await
                    .expect("superseded socket closes promptly")
                    .expect("fixture reads socket");
            assert_eq!(
                read, 0,
                "renewal cannot authorize earlier generation's MQTT CONNECT"
            );
        };
        let (result, ()) = tokio::join!(pending, no_connect);
        assert!(
            matches!(result, Err(MarketStreamError::Client(source)) if matches!(source.as_ref(), webull_client::Error::AuthenticationRequired))
        );
    }
    let (fresh, _socket) = tokio::join!(
        client.connect_market_stream_at(&endpoint),
        server_upgrade(&listener, 0)
    );
    assert!(
        fresh.is_ok(),
        "stale unsent reservations must not consume connection retention"
    );
}

#[test]
fn au_wss_endpoints_and_subscription_validation() {
    assert_eq!(
        MarketStreamEndpoint::new(Environment::Production)
            .unwrap_or_else(|error| panic!("fixture endpoint: {error}"))
            .as_str(),
        "wss://data-api.webull.com.au:8883/mqtt"
    );
    assert_eq!(
        MarketStreamEndpoint::new(Environment::Test)
            .unwrap_or_else(|error| panic!("fixture endpoint: {error}"))
            .as_str(),
        "wss://data-api.uat.webullbroker.com:8883/mqtt"
    );
    assert!(MarketStreamEndpoint::custom("ws://data-api.webull.com.au:8883/mqtt").is_err());
    assert!(MarketStreamEndpoint::custom("wss://key:secret@data-api.webull.com.au/mqtt").is_err());
    let symbol = StockSymbol::new("AAPL").unwrap_or_else(|error| panic!("fixture symbol: {error}"));
    assert!(
        MarketSubscription::new(
            StockCategory::UsStock,
            vec![symbol.clone(), symbol],
            vec![StreamDataType::Tick]
        )
        .is_err()
    );
}

#[tokio::test]
async fn subscription_wait_preserves_accepted_records_and_queue_diagnostics() {
    use httpmock::{HttpMockRequest, HttpMockResponse};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let (release, ready) = mpsc::channel();
    let ready = Mutex::new(ready);
    let started = Arc::new(tokio::sync::Notify::new());
    let started_by_request = Arc::clone(&started);
    let fixture = async {
        let mut socket = server_upgrade(&listener, 0).await;
        started.notified().await;
        let mut packets = Vec::new();
        for id in 1..=3 {
            packets.extend(publish(0x32, "echo", Some(id), &[]));
        }
        write_server(&mut socket, 0x82, &packets).await;
        for id in 1..=3 {
            assert_eq!(read_client(&mut socket).await, (2, vec![0x40, 2, 0, id]));
        }
        release
            .send(())
            .unwrap_or_else(|error| panic!("fixture release: {error}"));
        assert_eq!(read_client(&mut socket).await, (2, vec![0xe0, 0]));
        assert_eq!(read_client(&mut socket).await, (8, vec![3, 232]));
        write_server(&mut socket, 0x88, &[3, 232]).await;
    };
    let session = async {
        let mut stream = client
            .connect_market_stream_at(&endpoint)
            .await
            .unwrap_or_else(|error| panic!("fixture connect: {error}"));
        let fixture_request = http
            .mock_async(move |when, then| {
                when.method(POST).path("/market-data/streaming/subscribe");
                then.respond_with(move |_request: &HttpMockRequest| {
                    started_by_request.notify_one();
                    ready
                        .lock()
                        .unwrap_or_else(|error| panic!("fixture gate: {error}"))
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap_or_else(|error| panic!("fixture release: {error}"));
                    HttpMockResponse::builder().status(200).build()
                });
            })
            .await;
        let selected = MarketSubscription::new(
            StockCategory::UsStock,
            vec![
                StockSymbol::new("AAPL").unwrap_or_else(|error| panic!("fixture symbol: {error}")),
            ],
            vec![StreamDataType::Tick],
        )
        .unwrap_or_else(|error| panic!("fixture selection: {error}"));
        stream
            .subscribe(&MarketSubscribe::new(selected, false))
            .await
            .unwrap_or_else(|error| panic!("fixture subscribe: {error}"));
        fixture_request.assert_async().await;
        let queued = stream.diagnostics();
        assert_eq!(queued.accepted, 3);
        assert_eq!(queued.delivered, 0);
        assert_eq!(queued.queued, 3);
        assert!(queued.oldest_age.is_some());
        stream
            .shutdown()
            .await
            .unwrap_or_else(|error| panic!("fixture shutdown: {error}"));
        for sequence in 1..=3 {
            let event = stream
                .next_event()
                .await
                .unwrap_or_else(|error| panic!("fixture event: {error}"))
                .unwrap_or_else(|| panic!("record missing"));
            assert_eq!(event.sequence, sequence);
            assert!(matches!(event.event, MarketStreamEvent::Echo));
        }
        assert!(
            stream
                .next_event()
                .await
                .unwrap_or_else(|error| panic!("fixture close: {error}"))
                .is_none()
        );
    };
    tokio::join!(fixture, session);
}

#[tokio::test]
async fn mqtt_keepalive_is_serviced_during_market_silence_and_missing_pingresp_is_explicit() {
    use std::time::Duration;
    use tokio::sync::oneshot;

    let http = MockServer::start_async().await;
    let client = client(&http).await;
    let (listener, endpoint) = listener().await;
    let (first_ping, first_ping_seen) = oneshot::channel();
    let (second_ping, second_ping_seen) = oneshot::channel();
    let (done, complete) = oneshot::channel();
    let fixture = async {
        let mut socket = server_upgrade(&listener, 0).await;
        assert_eq!(read_client(&mut socket).await, (2, vec![0xc0, 0]));
        first_ping
            .send(())
            .unwrap_or_else(|()| panic!("fixture ping signal"));
        let mut payload = vec![0xd0, 0];
        payload.extend(publish(0x30, "echo", None, &[]));
        write_server(&mut socket, 0x82, &payload).await;
        assert_eq!(read_client(&mut socket).await, (2, vec![0xc0, 0]));
        second_ping
            .send(())
            .unwrap_or_else(|()| panic!("fixture ping signal"));
        complete
            .await
            .unwrap_or_else(|error| panic!("fixture shutdown signal: {error}"));
    };
    let session = async {
        let mut stream = client
            .connect_market_stream_at(&endpoint)
            .await
            .unwrap_or_else(|error| panic!("fixture connection: {error}"));
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::time::resume();
        let event = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture heartbeat: {error}"))
            .unwrap_or_else(|| panic!("echo missing"));
        first_ping_seen
            .await
            .unwrap_or_else(|error| panic!("fixture ping: {error}"));
        assert!(matches!(event.event, MarketStreamEvent::Echo));
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::time::resume();
        let pending = stream.next_event();
        tokio::pin!(pending);
        tokio::select! {
            result = &mut pending => panic!("stream stopped before ping: {result:?}"),
            signal = second_ping_seen => signal.unwrap_or_else(|error| panic!("fixture ping: {error}")),
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(30)).await;
        let outcome = pending.await;
        tokio::time::resume();
        assert!(matches!(outcome, Err(MarketStreamError::HeartbeatTimeout)));
        done.send(())
            .unwrap_or_else(|()| panic!("fixture shutdown signal"));
    };
    tokio::join!(fixture, session);
}
