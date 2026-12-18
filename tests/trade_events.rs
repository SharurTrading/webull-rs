// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Credential-free HTTP/2 event service fixtures for the AU gRPC and SSE
//! channels. The server and client futures are joined by the test owner.

use bytes::Bytes;
use http::{HeaderMap, Response, request::Parts};
use httpmock::prelude::*;
use std::{future::poll_fn, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use webull_client::{
    Client, Clock, Credentials, Decimal, Endpoints, Environment, Region, SignatureAlgorithm,
    Timestamp,
    trade_events::{
        EventOrderStatus, TradeEvent, TradeEventChannel, TradeEventEndpoint, TradeEventError,
        TradeEventScene, TradeEventTerminalKind,
    },
    trading_account::AccountId,
};

struct FixedClock;
impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(1_700_000_000)
            .unwrap_or_else(|error| panic!("fixture clock: {error}"))
    }
}
async fn client(server: &MockServer, key: &str) -> Client {
    client_with_region(server, key, None).await
}
async fn client_with_region(server: &MockServer, key: &str, region: Option<Region>) -> Client {
    client_with_algorithm(server, key, region, None).await
}

async fn client_with_algorithm(
    server: &MockServer,
    key: &str,
    region: Option<Region>,
    algorithm: Option<SignatureAlgorithm>,
) -> Client {
    let builder = Client::builder(
        Credentials::new(key, "synthetic-secret")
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
            .unwrap_or_else(|error| panic!("fixture endpoint: {error}")),
    )
    .clock(FixedClock)
    .nonce_source(|| Ok("fixed-nonce".to_owned()));
    let builder = if let Some(algorithm) = algorithm {
        builder.signature_algorithm(algorithm)
    } else {
        builder
    };
    let client = builder
        .build()
        .unwrap_or_else(|error| panic!("fixture client: {error}"));
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(serde_json::json!({"token_check_enabled":false}));
        })
        .await;
    client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("fixture authentication: {error}"));
    config.assert_async().await;
    client
}
fn account() -> AccountId {
    AccountId::new("account-1").unwrap_or_else(|error| panic!("fixture account: {error}"))
}
async fn listener() -> (TcpListener, TradeEventEndpoint) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|error| panic!("fixture bind: {error}"));
    let endpoint = TradeEventEndpoint::custom(&format!(
        "http://{}/",
        listener
            .local_addr()
            .unwrap_or_else(|error| panic!("fixture address: {error}"))
    ))
    .unwrap_or_else(|error| panic!("fixture event origin: {error}"));
    (listener, endpoint)
}

#[tokio::test]
async fn hk_legacy_algorithm_signs_both_event_channels_as_explicitly_configured() {
    for (channel, signature, content_type) in [
        (
            TradeEventChannel::Sse,
            "gFvb3I9o8mPqaLKITZvWAeNLB5k=",
            "text/event-stream",
        ),
        (
            TradeEventChannel::Grpc,
            "0UBKeI9JJB2qWwGKPMkuIWT+a9Q=",
            "application/grpc",
        ),
    ] {
        let http = MockServer::start_async().await;
        let client = client_with_algorithm(
            &http,
            "synthetic-legacy-event-key",
            Some(Region::Hk),
            Some(SignatureAlgorithm::HmacSha1Legacy),
        )
        .await;
        let (listener, endpoint) = listener().await;
        let fixture = async {
            let (mut conn, request, body, mut response) = receive_request(&listener).await;
            assert_eq!(request.headers["x-signature-algorithm"], "HMAC-SHA1");
            // Independent golden values use fixed synthetic credentials and the
            // SDK's pathless MD5/HMAC-SHA1 event canonicalization.
            assert_eq!(request.headers["x-signature"], signature);
            let frame = match channel {
                TradeEventChannel::Sse => {
                    assert_eq!(body, br#"{"subscribeType":1,"timestamp":1700000000000,"accounts":["account-1"]}"#);
                    sse_frame("subscribeSuccess", "30000", false)
                }
                TradeEventChannel::Grpc => {
                    assert_eq!(
                        &body[5..],
                        b"\x08\x01\x10\x80\xd0\x95\xff\xbc\x31\x2a\x09account-1"
                    );
                    grpc_message(0, "30000", false)
                }
                _ => panic!("fixture channel"),
            };
            let mut stream = approve_response(&mut response, content_type);
            send(&mut stream, frame, false);
            let _ = poll_fn(|context| conn.poll_closed(context)).await;
        };
        let session = async {
            let mut stream = client
                .subscribe_trade_events_at(channel, &[account()], &endpoint)
                .await
                .expect("legacy HK subscription");
            let event = stream
                .next_event()
                .await
                .expect("legacy acknowledgement")
                .expect("ack record");
            assert!(matches!(
                event.event,
                TradeEvent::SubscriptionAccepted { .. }
            ));
            stream.shutdown().await;
        };
        tokio::join!(fixture, session);
    }
}

type Server = h2::server::Connection<TcpStream, Bytes>;
async fn receive_request(
    listener: &TcpListener,
) -> (Server, Parts, Vec<u8>, h2::server::SendResponse<Bytes>) {
    let (socket, _) = listener
        .accept()
        .await
        .unwrap_or_else(|error| panic!("fixture accept: {error}"));
    let mut connection = h2::server::handshake(socket)
        .await
        .unwrap_or_else(|error| panic!("fixture handshake: {error}"));
    let (request, response) = connection
        .accept()
        .await
        .unwrap_or_else(|| panic!("fixture request missing"))
        .unwrap_or_else(|error| panic!("fixture request: {error}"));
    let (parts, mut body) = request.into_parts();
    let read = async {
        let mut received = Vec::new();
        while let Some(chunk) = body.data().await {
            let bytes = chunk.unwrap_or_else(|error| panic!("fixture body: {error}"));
            body.flow_control()
                .release_capacity(bytes.len())
                .unwrap_or_else(|error| panic!("fixture capacity: {error}"));
            received.extend_from_slice(&bytes);
        }
        received
    };
    let received = tokio::select! {
        received=read=>received,
        result=poll_fn(|context|connection.poll_closed(context))=>panic!("fixture connection ended before request body: {result:?}"),
    };
    (connection, parts, received, response)
}
fn order_payload(scene: &str, status: &str, account: &str) -> String {
    serde_json::json!({"account_id":account,"request_id":"request-123","order_id":"order-123","client_order_id":"client-order-123","instrument_id":"913256135","order_status":status,"symbol":"AAPL","short_name":"Apple Inc","qty":"3.0000000000","filled_price":"0E-10","filled_qty":"0E-10","side":"BUY","scene_type":scene,"category":"US_STOCK","order_type":"LIMIT","actual_commission":"0.01","receivable_commission":"0.01","fees":[{"type":"FINRA_CAT_REGULATORY_FEE","actual_value":"0.01","receivable_value":"0.01"}]}).to_string()
}

#[test]
fn documented_jp_event_without_order_id_or_nonfill_price_decodes() {
    let payload = serde_json::json!({
        "request_id":"request-123", "account_id":"account-1",
        "client_order_id":"client-order-123","instrument_id":"913256135",
        "order_status":"FAILED","symbol":"AAPL","qty":"10.00",
        "filled_qty":"0","side":"BUY","scene_type":"PLACE_FAILED",
        "category":"US_STOCK","order_type":"LIMIT"
    });
    let order = serde_json::from_value::<webull_client::trade_events::TradeEventOrder>(payload)
        .expect("documented JP failed order event");
    assert_eq!(order.scene_type, TradeEventScene::PlaceFailed);
    assert!(order.order_id.is_none());
    assert!(order.filled_price.is_none());
}

#[tokio::test]
async fn all_regions_decode_documented_equity_event_evidence() {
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
        for channel in [TradeEventChannel::Sse, TradeEventChannel::Grpc] {
            let http = MockServer::start_async().await;
            let client =
                client_with_region(&http, "synthetic-regional-event-key", Some(region)).await;
            let (listener, endpoint) = listener().await;
            let id_optional = matches!(region, Region::Eu | Region::Jp | Region::Sg | Region::Th);
            let price_optional = id_optional || matches!(region, Region::Us | Region::Br);
            let fixture = async {
                let (mut conn, _, _, mut response) = receive_request(&listener).await;
                let mut payload: serde_json::Value =
                    serde_json::from_str(&order_payload("PLACE_FAILED", "FAILED", "account-1"))
                        .expect("fixture payload");
                let fields = payload.as_object_mut().expect("fixture fields");
                if id_optional {
                    fields.remove("order_id");
                }
                if price_optional {
                    fields.remove("filled_price");
                }
                if region == Region::Mx {
                    payload["scene_type"] = serde_json::json!("MODIFY_SUCCESS");
                    payload["order_status"] = serde_json::json!("WORKING");
                }
                let (content, mut frames) = match channel {
                    TradeEventChannel::Sse => (
                        "text/event-stream",
                        sse_frame("subscribeSuccess", "30000", false),
                    ),
                    TradeEventChannel::Grpc => {
                        ("application/grpc", grpc_message(0, "30000", false))
                    }
                    _ => panic!("fixture channel"),
                };
                frames.extend(match channel {
                    TradeEventChannel::Sse => sse_frame("event", &payload.to_string(), true),
                    TradeEventChannel::Grpc => grpc_message(1024, &payload.to_string(), true),
                    _ => panic!("fixture channel"),
                });
                let mut stream = approve_response(&mut response, content);
                send(&mut stream, frames, false);
                let _ = poll_fn(|context| conn.poll_closed(context)).await;
            };
            let session = async {
                let mut stream = client
                    .subscribe_trade_events_at(channel, &[account()], &endpoint)
                    .await
                    .expect("regional event subscription");
                assert!(matches!(
                    stream
                        .next_event()
                        .await
                        .expect("regional ack")
                        .expect("ack record")
                        .event,
                    TradeEvent::SubscriptionAccepted { .. }
                ));
                let record = stream
                    .next_event()
                    .await
                    .expect("regional event")
                    .expect("event record");
                let TradeEvent::Order(order) = record.event else {
                    panic!("expected order event");
                };
                assert_eq!(order.order_id.is_none(), id_optional);
                assert_eq!(order.filled_price.is_none(), price_optional);
                if region == Region::Mx {
                    assert_eq!(order.order_status, EventOrderStatus::Working);
                }
                stream.shutdown().await;
                assert!(
                    stream
                        .next_event()
                        .await
                        .expect("closed regional stream")
                        .is_none()
                );
            };
            tokio::join!(fixture, session);
        }
    }
}
fn sse_frame(kind: &str, payload: &str, business: bool) -> Vec<u8> {
    let mut envelope = serde_json::json!({"subscribeType":1,"contentType":if business{"application/json"}else{"text/plain"},"payload":payload,"requestId":"stream-request-1","timestamp":1_764_157_235_524_i64});
    if business {
        envelope["eventType"] = serde_json::json!(1024);
    }
    format!("id:\r\ndata: {envelope}\r\nevent: {kind}\r\n\r\n").into_bytes()
}
fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 128 {
        out.push(
            u8::try_from(value & 127).unwrap_or_else(|error| panic!("fixture varint: {error}"))
                | 128,
        );
        value >>= 7;
    }
    out.push(u8::try_from(value).unwrap_or_else(|error| panic!("fixture varint: {error}")));
}
fn protobuf_text(tag: u8, text: &str, out: &mut Vec<u8>) {
    out.push(tag * 8 + 2);
    varint(
        u64::try_from(text.len()).unwrap_or_else(|error| panic!("fixture text: {error}")),
        out,
    );
    out.extend_from_slice(text.as_bytes());
}
fn grpc_message(kind: u32, payload: &str, business: bool) -> Vec<u8> {
    let mut body = Vec::new();
    if kind != 0 {
        body.push(8);
        varint(u64::from(kind), &mut body);
    }
    body.extend_from_slice(&[16, 1]);
    protobuf_text(
        3,
        if business {
            "application/json"
        } else {
            "text/plain"
        },
        &mut body,
    );
    protobuf_text(4, payload, &mut body);
    protobuf_text(5, "stream-request-1", &mut body);
    body.push(48);
    varint(1_764_157_235_524, &mut body);
    let mut framed = vec![0];
    framed.extend_from_slice(
        &u32::try_from(body.len())
            .unwrap_or_else(|error| panic!("fixture message length: {error}"))
            .to_be_bytes(),
    );
    framed.extend(body);
    framed
}
fn approve_response(
    response: &mut h2::server::SendResponse<Bytes>,
    content_type: &str,
) -> h2::SendStream<Bytes> {
    response
        .send_response(
            Response::builder()
                .status(200)
                .header("content-type", content_type)
                .body(())
                .unwrap_or_else(|error| panic!("fixture response: {error}")),
            false,
        )
        .unwrap_or_else(|error| panic!("fixture response: {error}"))
}
fn send(stream: &mut h2::SendStream<Bytes>, bytes: impl Into<Bytes>, end: bool) {
    stream
        .send_data(bytes.into(), end)
        .unwrap_or_else(|error| panic!("fixture send: {error}"));
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one causal fixture verifies fragmented SSE delivery, prefix order, and cross-channel lease until the terminal result drains"
)]
async fn sse_orders_preserve_fragmentation_prefix_terminal_and_cross_channel_lease() {
    let http = MockServer::start_async().await;
    let client = client(&http, "synthetic-sse-key").await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let (mut conn, request, body, mut response) = receive_request(&listener).await;
        assert_eq!(request.uri.path(), "/subscribe/sse");
        assert_eq!(request.method, http::Method::POST);
        assert_eq!(request.version, http::Version::HTTP_2);
        assert_eq!(request.headers["content-type"], "application/json");
        assert_eq!(request.headers["accept"], "text/event-stream");
        assert_eq!(request.headers["x-app-key"], "synthetic-sse-key");
        assert_eq!(
            request.headers["x-signature"],
            concat!("NMQUQ4sxk56GrI5c", "stxGpxyuLS2SyayaqpBVYCuWsI4=")
        );
        assert!(request.headers.contains_key("x-request-id"));
        assert!(!request.headers.contains_key("x-app-secret"));
        assert_eq!(
            body,
            br#"{"subscribeType":1,"timestamp":1700000000000,"accounts":["account-1"]}"#
        );
        let mut stream = approve_response(&mut response, "text/event-stream; charset=utf-8");
        let mut frames = sse_frame("subscribeSuccess", "30000", false);
        frames.extend_from_slice(b": heartbeat\r\n\r\n");
        frames.extend(sse_frame(
            "event",
            &order_payload("CANCEL_SUCCESS", "CANCELLED", "account-1"),
            true,
        ));
        frames.extend(sse_frame(
            "subscribeExpired",
            "synthetic provider reason",
            false,
        ));
        // Split the initial CRLF boundary and order JSON escape sequence across
        // several transport chunks; event parsing cannot rely on frame layout.
        send(&mut stream, frames[..4].to_vec(), false);
        send(&mut stream, frames[4..101].to_vec(), false);
        send(&mut stream, frames[101..].to_vec(), true);
        let _ = poll_fn(|context| conn.poll_closed(context)).await;
    };
    let session = async {
        let mut stream = client
            .subscribe_trade_events_at(TradeEventChannel::Sse, &[account()], &endpoint)
            .await
            .unwrap_or_else(|error| panic!("fixture subscribe: {error}"));
        assert!(!stream.is_confirmed());
        let record = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture ack: {error}"))
            .unwrap_or_else(|| panic!("subscription ack missing"));
        let generation = record.generation.clone();
        assert_eq!(record.sequence, 1);
        assert!(record.subscription_confirmed);
        assert!(
            matches!(record.event,TradeEvent::SubscriptionAccepted{duration:Some(delay)} if delay==Duration::from_secs(30))
        );
        assert!(matches!(
            client
                .clone()
                .subscribe_trade_events_at(TradeEventChannel::Grpc, &[account()], &endpoint)
                .await,
            Err(TradeEventError::AlreadyActive)
        ));
        let heartbeat = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture heartbeat: {error}"))
            .unwrap_or_else(|| panic!("heartbeat missing"));
        assert_eq!(heartbeat.sequence, 2);
        assert_eq!(heartbeat.generation, generation);
        assert!(matches!(
            heartbeat.event,
            TradeEvent::Heartbeat { payload: None }
        ));
        let order = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture order: {error}"))
            .unwrap_or_else(|| panic!("order missing"));
        assert_eq!(order.sequence, 3);
        assert_eq!(order.generation, generation);
        let TradeEvent::Order(order) = order.event else {
            panic!("unexpected order event");
        };
        assert_eq!(order.order_status, EventOrderStatus::Cancelled);
        assert_eq!(order.scene_type, TradeEventScene::CancelSuccess);
        assert_eq!(order.filled_price, Some(Decimal::ZERO));
        assert_eq!(order.filled_price.map(|price| price.scale()), Some(10));
        assert_eq!(order.client_order_id.as_str(), "client-order-123");
        assert!(matches!(
            stream.next_event().await,
            Err(TradeEventError::ProviderTerminal {
                kind: TradeEventTerminalKind::SubscriptionExpired,
                ..
            })
        ));
        assert_eq!(stream.diagnostics().accepted, 3);
        assert_eq!(stream.diagnostics().delivered, 3);
        assert!(
            stream
                .next_event()
                .await
                .unwrap_or_else(|error| panic!("fixture end: {error}"))
                .is_none()
        );
    };
    tokio::join!(fixture, session);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture tests exact gRPC framing, accepted events, and independent HTTP header and trailer evidence"
)]
async fn grpc_signs_unframed_protobuf_and_retains_status_trailers_after_orders() {
    let http = MockServer::start_async().await;
    let client = client(&http, "synthetic-grpc-key").await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let (mut conn, request, body, mut response) = receive_request(&listener).await;
        assert_eq!(
            request.uri.path(),
            "/grpc.trade.event.EventService/Subscribe"
        );
        assert_eq!(request.headers["content-type"], "application/grpc");
        assert_eq!(request.headers["te"], "trailers");
        assert_eq!(
            request.headers["x-signature"],
            concat!("ZRr6BR5hJQPpR+vm", "Gm4Gg/GKq1cXNXp7F/MHQKz9U30=")
        );
        assert_eq!(&body[..5], &[0, 0, 0, 0, 20]);
        assert_eq!(
            &body[5..],
            b"\x08\x01\x10\x80\xd0\x95\xff\xbc\x31\x2a\x09account-1"
        );
        let mut stream = response
            .send_response(
                Response::builder()
                    .status(200)
                    .header("content-type", "application/grpc")
                    .header("x-request-id", "initial-grpc-request")
                    .header("retry-after", "1")
                    .body(())
                    .expect("fixture initial response"),
                false,
            )
            .expect("fixture initial response");
        let mut frames = grpc_message(0, "30000", false);
        frames.extend(grpc_message(1, "", false));
        frames.extend(grpc_message(
            1024,
            &order_payload("PLACE_FAILED", "FAILED", "account-1"),
            true,
        ));
        send(&mut stream, frames[..2].to_vec(), false);
        send(&mut stream, frames[2..].to_vec(), false);
        let mut trailers = HeaderMap::new();
        trailers.insert("grpc-status", http::HeaderValue::from_static("14"));
        trailers.insert(
            "grpc-message",
            http::HeaderValue::from_static("synthetic%20unavailable"),
        );
        trailers.insert(
            "x-request-id",
            http::HeaderValue::from_static("final-grpc-request"),
        );
        trailers.insert("retry-after", http::HeaderValue::from_static("60"));
        stream
            .send_trailers(trailers)
            .unwrap_or_else(|error| panic!("fixture trailers: {error}"));
        let _ = poll_fn(|context| conn.poll_closed(context)).await;
    };
    let session = async {
        let mut stream = client
            .subscribe_trade_events_at(TradeEventChannel::Grpc, &[account()], &endpoint)
            .await
            .unwrap_or_else(|error| panic!("fixture subscribe: {error}"));
        let first = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture ack: {error}"))
            .unwrap_or_else(|| panic!("fixture ack missing"));
        assert!(matches!(
            first.event,
            TradeEvent::SubscriptionAccepted { .. }
        ));
        assert!(matches!(
            stream
                .next_event()
                .await
                .unwrap_or_else(|error| panic!("fixture ping: {error}"))
                .unwrap_or_else(|| panic!("fixture ping missing"))
                .event,
            TradeEvent::Heartbeat { .. }
        ));
        let record = stream
            .next_event()
            .await
            .unwrap_or_else(|error| panic!("fixture order: {error}"))
            .unwrap_or_else(|| panic!("fixture order missing"));
        assert_eq!(record.sequence, 3);
        assert_eq!(
            record.metadata.timestamp.map(Timestamp::as_millisecond),
            Some(1_764_157_235_524)
        );
        let TradeEvent::Order(order) = record.event else {
            panic!("unexpected order event");
        };
        assert_eq!(order.scene_type, TradeEventScene::PlaceFailed);
        assert_eq!(order.order_status, EventOrderStatus::Failed);
        let error = stream
            .next_event()
            .await
            .expect_err("fixture trailers must be reported");
        assert!(matches!(
            &error,
            TradeEventError::GrpcStatus {
                status: 14,
                message: Some(_),
                http_status: 200,
                request_id: Some(header_id),
                retry_after: Some(header_delay),
                trailer_request_id: Some(trailer_id),
                trailer_retry_after: Some(trailer_delay),
            } if header_id.expose_sensitive_text() == "initial-grpc-request"
                && trailer_id.expose_sensitive_text() == "final-grpc-request"
                && *header_delay == Duration::from_secs(1)
                && *trailer_delay == Duration::from_secs(60)
        ));
        assert!(!format!("{error:?}").contains("synthetic%20unavailable"));
        assert!(!format!("{error:?}").contains("initial-grpc-request"));
        assert!(!format!("{error:?}").contains("final-grpc-request"));
        assert!(
            matches!(client.subscribe_trade_events_at(TradeEventChannel::Sse,&[account()],&endpoint).await,Err(TradeEventError::Cooldown{retry_after}) if retry_after>Duration::from_secs(1)&&retry_after<=Duration::from_secs(60))
        );
    };
    tokio::join!(fixture, session);
}

#[tokio::test]
async fn http_retry_after_and_provider_code_apply_across_channels() {
    let http = MockServer::start_async().await;
    let client = client(&http, "synthetic-rate-key").await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let (mut conn, _, _, mut response) = receive_request(&listener).await;
        let mut stream = response
            .send_response(
                Response::builder()
                    .status(429)
                    .header("retry-after", "60")
                    .header("x-request-id", "fixture-request")
                    .header("content-type", "application/json")
                    .body(())
                    .unwrap_or_else(|error| panic!("fixture response: {error}")),
                false,
            )
            .unwrap_or_else(|error| panic!("fixture response: {error}"));
        send(
            &mut stream,
            Bytes::from_static(
                br#"{"error_code":"RATE_LIMIT","message":"synthetic provider message"}"#,
            ),
            true,
        );
        let _ = poll_fn(|context| conn.poll_closed(context)).await;
    };
    let session = async {
        let outcome = client
            .subscribe_trade_events_at(TradeEventChannel::Sse, &[account()], &endpoint)
            .await;
        let Err(error) = outcome else {
            panic!("fixture should reject");
        };
        assert!(
            matches!(&error,TradeEventError::Http{status:429,retry_after:Some(delay),provider_code:Some(code),request_id:Some(id),body_complete:true,..} if *delay==Duration::from_secs(60)&&code.expose_sensitive_text()=="RATE_LIMIT"&&id.expose_sensitive_text()=="fixture-request")
        );
        assert!(!format!("{error:?}").contains("synthetic provider message"));
        assert!(
            matches!(client.clone().subscribe_trade_events_at(TradeEventChannel::Grpc,&[account()],&endpoint).await,Err(TradeEventError::Cooldown{retry_after}) if retry_after>Duration::ZERO&&retry_after<=Duration::from_secs(60))
        );
    };
    tokio::join!(fixture, session);
}

#[tokio::test]
async fn grpc_http_failure_preserves_final_trailer_cooldown() {
    let http = MockServer::start_async().await;
    let client = client(&http, "synthetic-grpc-http-failure-key").await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let (mut conn, _, _, mut response) = receive_request(&listener).await;
        let mut stream = response
            .send_response(
                Response::builder()
                    .status(429)
                    .header("content-type", "application/json")
                    .header("x-request-id", "http-initial-request")
                    .header("retry-after", "1")
                    .body(())
                    .expect("fixture HTTP failure response"),
                false,
            )
            .expect("fixture HTTP failure response");
        send(
            &mut stream,
            Bytes::from_static(br#"{"error_code":"RATE_LIMIT","message":"synthetic quota"}"#),
            false,
        );
        let mut trailers = HeaderMap::new();
        trailers.insert(
            "x-request-id",
            http::HeaderValue::from_static("http-final-request"),
        );
        trailers.insert("retry-after", http::HeaderValue::from_static("60"));
        stream
            .send_trailers(trailers)
            .expect("fixture failure trailers");
        let _ = poll_fn(|context| conn.poll_closed(context)).await;
    };
    let session = async {
        let Err(error) = client
            .subscribe_trade_events_at(TradeEventChannel::Grpc, &[account()], &endpoint)
            .await
        else {
            panic!("fixture HTTP 429 must reject");
        };
        assert!(matches!(&error, TradeEventError::Http {
                status: 429,
                retry_after: Some(delay),
                provider_code: Some(code),
                request_id: Some(id),
                trailer_request_id: Some(trailer_id),
                trailer_retry_after: Some(trailer_delay),
                body_complete: true,
                ..
            } if *delay == Duration::from_secs(1)
                && code.expose_sensitive_text() == "RATE_LIMIT"
                && id.expose_sensitive_text() == "http-initial-request"
                && trailer_id.expose_sensitive_text() == "http-final-request"
                && *trailer_delay == Duration::from_secs(60)));
        assert!(!format!("{error:?}").contains("synthetic quota"));
        assert!(!format!("{error:?}").contains("http-initial-request"));
        assert!(!format!("{error:?}").contains("http-final-request"));
        assert!(
            matches!(tokio::time::timeout(Duration::from_millis(100),client.subscribe_trade_events_at(TradeEventChannel::Sse,&[account()],&endpoint)).await,Ok(Err(TradeEventError::Cooldown{retry_after})) if retry_after>Duration::from_secs(1)&&retry_after<=Duration::from_secs(60))
        );
    };
    tokio::join!(fixture, session);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "fixture verifies both event channels and both failure kinds preserve the same causal prefix and envelope evidence"
)]
async fn rejected_event_retains_envelope_metadata_after_accepted_prefix() {
    for (channel, kind) in [
        (TradeEventChannel::Sse, 1024),
        (TradeEventChannel::Sse, 5000),
        (TradeEventChannel::Grpc, 1024),
        (TradeEventChannel::Grpc, 5000),
    ] {
        let http = MockServer::start_async().await;
        let client = client(&http, "synthetic-event-evidence-key").await;
        let (listener, endpoint) = listener().await;
        let fixture = async {
            let (mut conn, _, _, mut response) = receive_request(&listener).await;
            let payload = order_payload("PLACE_FAILED", "FAILED", "account-1");
            let (content_type, mut frames) = match channel {
                TradeEventChannel::Sse => {
                    let mut frames = sse_frame("subscribeSuccess", "30000", false);
                    frames.extend(sse_frame("event", &payload, true));
                    ("text/event-stream", frames)
                }
                TradeEventChannel::Grpc => {
                    let mut frames = grpc_message(0, "30000", false);
                    frames.extend(grpc_message(1024, &payload, true));
                    ("application/grpc", frames)
                }
                _ => panic!("fixture channel"),
            };
            let rejected = match channel {
                TradeEventChannel::Sse => {
                    let envelope = serde_json::json!({
                        "eventType": kind,
                        "subscribeType": 1,
                        "contentType": "application/json",
                        "payload": "[]",
                        "requestId": "rejected-request",
                        "timestamp": 1_764_157_235_524_i64
                    });
                    format!("id:\ndata: {envelope}\nevent: event\n\n").into_bytes()
                }
                TradeEventChannel::Grpc => grpc_message(kind, "[]", true),
                _ => panic!("fixture channel"),
            };
            frames.extend(rejected);
            let mut stream = approve_response(&mut response, content_type);
            send(&mut stream, frames, true);
            let _ = poll_fn(|context| conn.poll_closed(context)).await;
        };
        let session = async {
            let mut stream = client
                .subscribe_trade_events_at(channel, &[account()], &endpoint)
                .await
                .expect("fixture subscription");
            for sequence in 1..=2 {
                let record = stream
                    .next_event()
                    .await
                    .expect("accepted record")
                    .expect("accepted prefix");
                assert_eq!(record.sequence, sequence);
            }
            let error = stream.next_event().await.expect_err("rejected event");
            assert!(!format!("{error:?}").contains("rejected-request"));
            assert!(!format!("{error:?}").contains("stream-request-1"));
            let metadata = match error {
                TradeEventError::Malformed {
                    field: "order payload",
                    metadata: Some(metadata),
                } if kind == 1024 => metadata,
                TradeEventError::UnknownEvent {
                    code: Some(5000),
                    event,
                    metadata: Some(metadata),
                } if kind == 5000 => {
                    assert_eq!(
                        event
                            .as_ref()
                            .map(webull_client::VenueMessage::expose_sensitive_text),
                        (channel == TradeEventChannel::Sse).then_some("event")
                    );
                    metadata
                }
                _ => panic!("rejected frame lost its failure classification or metadata"),
            };
            let expected_id = match channel {
                TradeEventChannel::Sse => "rejected-request",
                TradeEventChannel::Grpc => "stream-request-1",
                _ => panic!("fixture channel"),
            };
            assert_eq!(
                metadata
                    .request_id
                    .as_ref()
                    .map(webull_client::VenueMessage::expose_sensitive_text),
                Some(expected_id)
            );
            assert_eq!(
                metadata.timestamp.map(Timestamp::as_millisecond),
                Some(1_764_157_235_524)
            );
            assert_eq!(metadata.subscribe_type, Some(1));
            assert_eq!(metadata.event_type, Some(kind));
            assert_eq!(
                metadata
                    .content_type
                    .as_ref()
                    .map(webull_client::VenueMessage::expose_sensitive_text),
                Some("application/json")
            );
            assert_eq!(stream.diagnostics().accepted, 2);
            assert_eq!(stream.diagnostics().delivered, 2);
            assert!(
                stream
                    .next_event()
                    .await
                    .expect("drained terminal")
                    .is_none()
            );
        };
        tokio::join!(fixture, session);
    }
}

#[tokio::test]
async fn grpc_trailers_only_response_applies_retry_cooldown() {
    let http = MockServer::start_async().await;
    let client = client(&http, "synthetic-grpc-trailers-only-key").await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let (mut conn, _, _, mut response) = receive_request(&listener).await;
        response
            .send_response(
                Response::builder()
                    .status(200)
                    .header("content-type", "application/grpc")
                    .header("grpc-status", "8")
                    .header("grpc-message", "synthetic%20quota")
                    .header("x-request-id", "grpc-request")
                    .header("retry-after", "60")
                    .body(())
                    .expect("fixture trailers-only response"),
                true,
            )
            .expect("fixture trailers-only response");
        let _ = poll_fn(|context| conn.poll_closed(context)).await;
    };
    let session = async {
        let Err(error) = client
            .subscribe_trade_events_at(TradeEventChannel::Grpc, &[account()], &endpoint)
            .await
        else {
            panic!("trailers-only status must be a terminal outcome");
        };
        assert!(
            matches!(&error, TradeEventError::GrpcStatus { status: 8, http_status: 200, message: Some(message), request_id: Some(id), retry_after: Some(delay), trailer_request_id: None, trailer_retry_after: None } if message.expose_sensitive_text() == "synthetic%20quota" && id.expose_sensitive_text() == "grpc-request" && *delay == Duration::from_secs(60))
        );
        assert!(!format!("{error:?}").contains("synthetic%20quota"));
        assert!(!format!("{error:?}").contains("grpc-request"));
        assert!(
            matches!(tokio::time::timeout(Duration::from_millis(100), client.subscribe_trade_events_at(TradeEventChannel::Sse,&[account()],&endpoint)).await,Ok(Err(TradeEventError::Cooldown{retry_after})) if retry_after>Duration::ZERO&&retry_after<=Duration::from_secs(60))
        );
    };
    tokio::join!(fixture, session);
}

#[test]
fn endpoint_selection_stays_secure() {
    assert_eq!(
        TradeEventEndpoint::new(Environment::Production)
            .unwrap_or_else(|error| panic!("fixture endpoint: {error}"))
            .as_str(),
        "https://events-api.webull.com.au/"
    );
    assert_eq!(
        TradeEventEndpoint::new(Environment::Test)
            .unwrap_or_else(|error| panic!("fixture endpoint: {error}"))
            .as_str(),
        "https://au-events-api.uat.webullbroker.com/"
    );
    assert!(TradeEventEndpoint::custom("http://events-api.webull.com.au/").is_err());
    assert!(TradeEventEndpoint::custom("https://user:secret@events-api.webull.com.au/").is_err());
}

use std::fmt;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
    instrument::WithSubscriber,
    span::{Attributes, Id, Record},
};

struct Capture {
    output: Arc<Mutex<String>>,
    next_span: AtomicU64,
}
struct Visitor<'a>(&'a mut String);
impl Visit for Visitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        use std::fmt::Write as _;
        write!(self.0, "{}={value:?} ", field.name())
            .unwrap_or_else(|error| panic!("fixture capture: {error}"));
    }
}
impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(self.next_span.fetch_add(1, Ordering::Relaxed) + 1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut output = self
            .output
            .lock()
            .unwrap_or_else(|error| panic!("fixture capture: {error}"));
        output.push_str(event.metadata().target());
        output.push(' ');
        event.record(&mut Visitor(&mut output));
        output.push('\n');
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

#[tokio::test]
async fn h2_peer_goaway_debug_bytes_do_not_reach_consumer_trace_subscriber() {
    let http = MockServer::start_async().await;
    let client = client(&http, "synthetic-trace-key").await;
    let (listener, endpoint) = listener().await;
    let fixture = async {
        let (mut socket, _) = listener
            .accept()
            .await
            .unwrap_or_else(|error| panic!("fixture socket: {error}"));
        let mut preface = [0_u8; 24];
        socket
            .read_exact(&mut preface)
            .await
            .unwrap_or_else(|error| panic!("fixture preface: {error}"));
        assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
        // HTTP/2 SETTINGS from the server plus acknowledgement of client SETTINGS.
        socket
            .write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 4, 1, 0, 0, 0, 0])
            .await
            .unwrap_or_else(|error| panic!("fixture settings: {error}"));
        loop {
            let mut header = [0_u8; 9];
            socket
                .read_exact(&mut header)
                .await
                .unwrap_or_else(|error| panic!("fixture frame header: {error}"));
            let length = (usize::from(header[0]) << 16)
                | (usize::from(header[1]) << 8)
                | usize::from(header[2]);
            let mut data = vec![0_u8; length];
            socket
                .read_exact(&mut data)
                .await
                .unwrap_or_else(|error| panic!("fixture frame body: {error}"));
            if header[3] == 0 && header[4] & 1 != 0 {
                break;
            }
        }
        // GOAWAY last stream ID zero, error PROTOCOL_ERROR, followed by
        // arbitrary debug_data. h2 0.4.21 logs this raw field without scoping.
        let secret = b"synthetic-goaway-debug-secret";
        let length = u16::try_from(8 + secret.len())
            .unwrap_or_else(|error| panic!("fixture length: {error}"));
        let mut frame = vec![
            0,
            length.to_be_bytes()[0],
            length.to_be_bytes()[1],
            7,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
        ];
        frame.extend_from_slice(secret);
        socket
            .write_all(&frame)
            .await
            .unwrap_or_else(|error| panic!("fixture goaway: {error}"));
    };
    let output = Arc::new(Mutex::new(String::new()));
    let capture = Capture {
        output: Arc::clone(&output),
        next_span: AtomicU64::new(0),
    };
    let session = async {
        tracing::info!(marker = "outside-scope-capture");
        let result = client
            .subscribe_trade_events_at(TradeEventChannel::Sse, &[account()], &endpoint)
            .await;
        assert!(matches!(
            result,
            Err(TradeEventError::Http2 { .. } | TradeEventError::StreamEnded)
        ));
    }
    .with_subscriber(capture);
    tokio::join!(fixture, session);
    let captured = output
        .lock()
        .unwrap_or_else(|error| panic!("fixture capture: {error}"));
    assert!(captured.contains("outside-scope-capture"));
    assert!(!captured.contains("synthetic-goaway-debug-secret"));
    assert!(!captured.contains("h2::"));
}

#[tokio::test]
async fn retry_after_survives_cancellation_while_http_error_body_is_stalled() {
    let http = MockServer::start_async().await;
    let client = client(&http, "synthetic-cooldown-key").await;
    let (listener, endpoint) = listener().await;
    let (body_consumed, observed) = tokio::sync::oneshot::channel();
    let fixture = async {
        let (mut conn, _, _, mut response) = receive_request(&listener).await;
        let mut stream = response
            .send_response(
                Response::builder()
                    .status(429)
                    .header("retry-after", "60")
                    .body(())
                    .expect("fixture response"),
                false,
            )
            .expect("fixture header");
        // Fill the HTTP/2 initial window. A later capacity grant proves the
        // client read the error body (and hence the rejection headers), while
        // the server deliberately leaves END_STREAM unsent.
        stream.reserve_capacity(65_535);
        poll_fn(|context| {
            if let std::task::Poll::Ready(result) = conn.poll_closed(context) {
                panic!("fixture prematurely disconnected: {result:?}");
            }
            if stream.capacity() >= 65_535 {
                return std::task::Poll::Ready(());
            }
            while let std::task::Poll::Ready(capacity) = stream.poll_capacity(context) {
                let capacity = capacity
                    .expect("fixture stream capacity")
                    .expect("fixture capacity grant");
                if capacity >= 65_535 {
                    return std::task::Poll::Ready(());
                }
            }
            std::task::Poll::Pending
        })
        .await;
        send(&mut stream, vec![b' '; 65_535], false);
        stream.reserve_capacity(1);
        poll_fn(|context| {
            if let std::task::Poll::Ready(result) = conn.poll_closed(context) {
                panic!("fixture prematurely disconnected: {result:?}");
            }
            while let std::task::Poll::Ready(capacity) = stream.poll_capacity(context) {
                let capacity = capacity
                    .expect("fixture stream capacity")
                    .expect("fixture window update");
                if capacity > 0 {
                    return std::task::Poll::Ready(());
                }
            }
            std::task::Poll::Pending
        })
        .await;
        body_consumed.send(()).expect("fixture receipt signal");
        let _ = poll_fn(|context| conn.poll_closed(context)).await;
    };
    let session = async {
        {
            let selected = [account()];
            let subscribe =
                client.subscribe_trade_events_at(TradeEventChannel::Sse, &selected, &endpoint);
            tokio::pin!(subscribe);
            tokio::select! {
                signal=observed=>signal.expect("fixture consumed body"),
                _=&mut subscribe=>panic!("subscription ended before body cancellation"),
            }
        }
        assert!(
            matches!(client.subscribe_trade_events_at(TradeEventChannel::Grpc,&[account()],&endpoint).await,Err(TradeEventError::Cooldown{retry_after}) if retry_after>Duration::ZERO&&retry_after<=Duration::from_secs(60))
        );
    };
    tokio::join!(fixture, session);
}
