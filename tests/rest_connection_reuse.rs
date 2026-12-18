// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Public REST connection ownership and HTTP/1 framing contracts.

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::{StreamExt as _, stream::FuturesUnordered};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};
use webull_client::{
    Client, ClientBuilder, Clock, Credentials, Endpoints, Error, RateLimit, RateLimitConfig,
    RateLimitKind, RateLimiter, Timestamp, TransportFailure, ValidationError,
    trading_account::AccountId,
    trading_orders::{CancelOrderRequest, ClientOrderId, OrderDisposition},
};

const FIXTURE_GUARD: Duration = Duration::from_secs(5);
const CONFIG_BODY: &str = r#"{"token_check_enabled":false}"#;

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(1_700_000_000).expect("fixture clock")
    }
}

async fn listener() -> TcpListener {
    TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("fixture listener")
}

fn fixture_builder(listener: &TcpListener) -> ClientBuilder {
    let credentials =
        Credentials::new("synthetic-key", "synthetic-secret").expect("fixture credentials");
    let endpoints = Endpoints::custom(&format!(
        "http://{}",
        listener.local_addr().expect("fixture address")
    ))
    .expect("fixture endpoint");
    let counter = AtomicUsize::new(0);
    Client::builder(credentials, endpoints)
        .clock(FixedClock)
        .admission_timeout(FIXTURE_GUARD)
        .nonce_source(move || {
            Ok(format!(
                "fixture-{}",
                counter.fetch_add(1, Ordering::Relaxed)
            ))
        })
}

fn fixture_client(listener: &TcpListener) -> Client {
    fixture_builder(listener).build().expect("fixture client")
}

async fn guarded<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(FIXTURE_GUARD, future)
        .await
        .expect("fixture exchanges complete")
}

async fn accept(listener: &TcpListener) -> BufReader<TcpStream> {
    let (stream, _) = listener.accept().await.expect("fixture accept");
    BufReader::new(stream)
}

struct Request {
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

async fn request(stream: &mut BufReader<TcpStream>, expected: &str) -> Option<Request> {
    let mut line = String::new();
    if stream.read_line(&mut line).await.expect("request line") == 0 {
        return None;
    }
    assert_eq!(line.trim_end(), expected);
    let mut headers = BTreeMap::new();
    loop {
        line.clear();
        assert_ne!(stream.read_line(&mut line).await.expect("header line"), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').expect("request header");
        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
    let length = headers.get("content-length").map_or(0, |value| {
        value.parse::<usize>().expect("fixture content length")
    });
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.expect("request body");
    Some(Request { headers, body })
}

async fn config_request(stream: &mut BufReader<TcpStream>) -> Option<Request> {
    request(stream, "GET /openapi/config HTTP/1.1").await
}

async fn reply(stream: &mut BufReader<TcpStream>, body: &str, extra_headers: &str) {
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{extra_headers}\r\n{body}",
        body.len()
    );
    stream
        .get_mut()
        .write_all(reply.as_bytes())
        .await
        .expect("fixture response");
}

async fn reply_config(stream: &mut BufReader<TcpStream>) {
    reply(stream, CONFIG_BODY, "").await;
}

async fn serve_config(stream: &mut BufReader<TcpStream>) {
    config_request(stream).await.expect("config request");
    reply_config(stream).await;
}

async fn initial_config(client: &Client, listener: &TcpListener) -> BufReader<TcpStream> {
    let server = async {
        let mut stream = accept(listener).await;
        serve_config(&mut stream).await;
        stream
    };
    let (config, stream) = guarded(async { tokio::join!(client.config(), server) }).await;
    config.expect("successful initial config");
    stream
}

async fn authenticate(client: &Client, listener: &TcpListener) -> BufReader<TcpStream> {
    let server = async {
        let mut stream = accept(listener).await;
        serve_config(&mut stream).await;
        stream
    };
    let (auth, stream) = guarded(async { tokio::join!(client.authenticate(), server) }).await;
    auth.expect("fixture authorization");
    stream
}

async fn assert_closed(stream: &mut BufReader<TcpStream>) {
    assert_eq!(
        guarded(stream.read(&mut [0])).await.expect("EOF"),
        0,
        "socket received unexpected request bytes"
    );
}

fn cancel_request() -> (ClientOrderId, CancelOrderRequest) {
    let account = AccountId::new("fixture-account").expect("fixture account");
    let id = ClientOrderId::new("fixture-order").expect("fixture order");
    let request = CancelOrderRequest::new(account, id.clone());
    (id, request)
}

async fn read_cancel(stream: &mut BufReader<TcpStream>) {
    let request = request(stream, "POST /trading/orders/cancel HTTP/1.1")
        .await
        .expect("cancel request");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&request.body).expect("cancel body"),
        serde_json::json!({"account_id":"fixture-account","client_order_id":"fixture-order"})
    );
}

#[tokio::test]
async fn sequential_clones_share_one_connection_and_sign_each_request() {
    let listener = listener().await;
    let client = fixture_client(&listener);
    let clone = client.clone();

    let calls = Box::pin(async {
        client.config().await.expect("initial config");
        clone.config().await.expect("second config");
    });
    let server = async {
        let mut stream = accept(&listener).await;
        let first = config_request(&mut stream).await.expect("first request");
        reply_config(&mut stream).await;
        let (reused, second) = if let Some(request) = config_request(&mut stream).await {
            (true, request)
        } else {
            stream = accept(&listener).await;
            let request = config_request(&mut stream).await.expect("second request");
            (false, request)
        };
        reply_config(&mut stream).await;
        (reused, first, second)
    };

    let ((), (reused, first, second)) = guarded(async { tokio::join!(calls, server) }).await;
    assert!(reused, "client opened a second TCP connection");
    assert_eq!(first.headers["x-signature-nonce"], "fixture-0");
    assert_eq!(second.headers["x-signature-nonce"], "fixture-1");
    assert_ne!(first.headers["x-signature"], second.headers["x-signature"]);
}

#[tokio::test]
async fn idle_slot_lives_until_final_clone_is_dropped() {
    let listener = listener().await;
    let client = fixture_client(&listener);
    let clone = client.clone();
    let mut stream = initial_config(&client, &listener).await;
    drop(client);

    let (response, ()) =
        guarded(async { tokio::join!(clone.config(), serve_config(&mut stream)) }).await;
    response.expect("clone retains connection ownership");
    drop(clone);
    assert_closed(&mut stream).await;
}

#[tokio::test]
async fn independent_clients_at_the_same_origin_do_not_share_sockets() {
    let listener = listener().await;
    let first = fixture_client(&listener);
    let second = fixture_client(&listener);
    let mut first_stream = initial_config(&first, &listener).await;
    let mut second_stream = initial_config(&second, &listener).await;

    let (result, ()) =
        guarded(async { tokio::join!(first.config(), serve_config(&mut first_stream)) }).await;
    result.expect("first client's own connection");
    drop(first);
    assert_closed(&mut first_stream).await;

    let (result, ()) =
        guarded(async { tokio::join!(second.config(), serve_config(&mut second_stream)) }).await;
    result.expect("second client's own connection");
    drop(second);
    assert_closed(&mut second_stream).await;
}

#[tokio::test]
async fn provider_close_directive_retires_the_connection() {
    let listener = listener().await;
    let client = fixture_client(&listener);
    let server = async {
        let mut stream = accept(&listener).await;
        config_request(&mut stream).await.expect("first request");
        reply(&mut stream, CONFIG_BODY, "Connection: close\r\n").await;
        stream
    };
    let (response, mut stream) = guarded(async { tokio::join!(client.config(), server) }).await;
    response.expect("response is accepted despite close directive");
    assert_closed(&mut stream).await;
    let mut fresh = initial_config(&client, &listener).await;
    drop(client);
    assert_closed(&mut fresh).await;
}

#[tokio::test]
async fn idle_fin_race_never_replays_the_attempt() {
    let listener = listener().await;
    let client = fixture_client(&listener);
    let mut stale = initial_config(&client, &listener).await;

    // A peer FIN can race the nonblocking idle health check. Either detect it
    // before dispatch and use a fresh socket, or retain the single committed
    // failure. Do not depend on how fast the reactor observes the close.
    stale.get_mut().shutdown().await.expect("provider FIN");
    let mut attempt = Box::pin(client.config());
    let fresh = guarded(async {
        tokio::select! {
            mut socket = accept(&listener) => {
                let (response, ()) = tokio::join!(&mut attempt, serve_config(&mut socket));
                response.expect("config on fresh socket");
                Some(socket)
            }
            outcome = &mut attempt => {
                assert!(matches!(outcome, Err(Error::Transport { category: TransportFailure::ResponseHeadersFailed, .. })));
                None
            }
        }
    }).await;
    drop(attempt);
    let mut fresh = if let Some(fresh) = fresh {
        assert_closed(&mut stale).await;
        fresh
    } else {
        let mut next_accept = Box::pin(listener.accept());
        assert!(
            futures_util::poll!(next_accept.as_mut()).is_pending(),
            "a committed stale send cannot reconnect"
        );
        drop(next_accept);
        let mut bytes = Vec::new();
        let result = guarded(stale.read_to_end(&mut bytes)).await;
        assert!(
            result.is_ok()
                || result.is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionReset)
        );
        assert!(
            bytes
                .windows(b"GET /openapi/config".len())
                .filter(|bytes| *bytes == b"GET /openapi/config")
                .count()
                <= 1
        );
        initial_config(&client, &listener).await
    };
    drop(client);
    assert_closed(&mut fresh).await;
}

#[tokio::test]
async fn idle_connection_age_controls_checkout_eligibility() {
    let listener = listener().await;
    let client = fixture_client(&listener);
    let mut stream = initial_config(&client, &listener).await;

    // Advance only when both peers are idle. Leaving simulated time paused
    // while waiting on actual sockets could auto-advance to an unrelated deadline.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(14)).await;
    tokio::time::resume();
    let (result, ()) =
        guarded(async { tokio::join!(client.config(), serve_config(&mut stream)) }).await;
    result.expect("warm connection before idle cutoff");

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(15)).await;
    tokio::time::resume();
    let mut fresh = initial_config(&client, &listener).await;
    assert_closed(&mut stream).await;
    drop(client);
    assert_closed(&mut fresh).await;
}

#[tokio::test]
async fn chunked_response_with_trailers_allows_reuse_after_final_frame() {
    let listener = listener().await;
    let client = fixture_client(&listener);
    let server = async {
        let mut stream = accept(&listener).await;
        config_request(&mut stream).await.expect("first request");
        let split = 12;
        let (first, second) = CONFIG_BODY.split_at(split);
        let response = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Fixture\r\n\r\n{:x}\r\n{first}\r\n{:x}\r\n{second}\r\n0\r\nX-Fixture: complete\r\n\r\n",
            first.len(),
            second.len()
        );
        stream
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .expect("chunked response");
        stream
    };
    let (result, mut stream) = guarded(async { tokio::join!(client.config(), server) }).await;
    result.expect("accepted chunked config");

    let (result, ()) =
        guarded(async { tokio::join!(client.config(), serve_config(&mut stream)) }).await;
    result.expect("second request after chunk terminator and trailer");
    drop(client);
    assert_closed(&mut stream).await;
}

#[tokio::test]
async fn slow_lease_does_not_block_exit_or_keep_displaced_idle_socket() {
    let listener = listener().await;
    let limit = RateLimit::new(2, Duration::from_secs(60)).expect("mutation limit");
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_order_mutation(limit)
            .expect("mutation capacity")
            .with_exit_reserve(1)
            .expect("exit reserve"),
    );
    let client = fixture_builder(&listener)
        .rate_limiter(limiter.clone())
        .build()
        .expect("fixture client");
    let clone = client.clone();
    let mut slow_stream = authenticate(&client, &listener).await;
    limiter
        .try_acquire(RateLimitKind::OrderMutation)
        .expect("ordinary capacity");
    assert!(limiter.try_acquire(RateLimitKind::OrderMutation).is_err());

    let mut slow = Box::pin(client.config());
    guarded(async {
        tokio::select! {
            _ = &mut slow => panic!("stalled request must still be active"),
            request = config_request(&mut slow_stream) => { request.expect("reused stalled request"); }
        }
    }).await;

    let (order_id, cancellation) = cancel_request();
    let exit_server = async {
        let mut stream = accept(&listener).await;
        read_cancel(&mut stream).await;
        reply(
            &mut stream,
            r#"{"client_order_id":"fixture-order","order_id":"venue-fixture"}"#,
            "",
        )
        .await;
        stream
    };
    let (ack, mut exit_stream) = guarded(async {
        tokio::select! {
            _ = &mut slow => panic!("slow request returned before its response"),
            result = async { tokio::join!(clone.cancel_order(&cancellation), exit_server) } => result,
        }
    }).await;
    assert_eq!(ack.expect("exit acknowledgement").client_order_id, order_id);
    assert!(
        limiter.try_acquire_exit().is_err(),
        "exit consumed reserved capacity"
    );

    // Complete the earlier, still active request after the exit. The most
    // recently completed clean transport displaces the current idle one.
    reply_config(&mut slow_stream).await;
    guarded(&mut slow).await.expect("stalled request finishes");
    drop(slow);
    assert_closed(&mut exit_stream).await;
    let (result, ()) =
        guarded(async { tokio::join!(client.config(), serve_config(&mut slow_stream)) }).await;
    result.expect("most recently completed socket remains warm");
}

#[tokio::test]
async fn dropping_reused_mutation_future_retires_lease_without_replay_or_refund() {
    let listener = listener().await;
    let limit = RateLimit::new(1, Duration::from_secs(60)).expect("mutation limit");
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_order_mutation(limit)
            .expect("mutation config"),
    );
    let client = fixture_builder(&listener)
        .rate_limiter(limiter.clone())
        .build()
        .expect("fixture client");
    let mut stream = authenticate(&client, &listener).await;
    let (_, cancellation) = cancel_request();
    let mut attempt = Box::pin(client.cancel_order(&cancellation));
    guarded(async {
        tokio::select! {
            _ = &mut attempt => panic!("mutation should wait for response"),
            () = read_cancel(&mut stream) => {}
        }
    })
    .await;
    drop(attempt);
    assert_closed(&mut stream).await;
    assert!(
        limiter.try_acquire_exit().is_err(),
        "dispatched attempt remains charged"
    );

    // The next legitimate operation is the first request on a fresh TCP
    // connection. A replayed cancellation would fail the request-line check.
    let mut fresh = initial_config(&client, &listener).await;
    drop(client);
    assert_closed(&mut fresh).await;
}

#[tokio::test]
async fn reused_mutation_truncation_retains_ambiguous_response_evidence() {
    let listener = listener().await;
    let limit = RateLimit::new(1, Duration::from_secs(60)).expect("mutation limit");
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_order_mutation(limit)
            .expect("mutation config"),
    );
    let client = fixture_builder(&listener)
        .rate_limiter(limiter.clone())
        .build()
        .expect("fixture client");
    let mut stream = authenticate(&client, &listener).await;
    let (id, cancellation) = cancel_request();
    let server = async {
        read_cancel(&mut stream).await;
        stream.get_mut().write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\nX-Request-ID: fixture-truncated\r\n\r\n{",
        ).await.expect("truncated response");
        stream
            .get_mut()
            .shutdown()
            .await
            .expect("truncated response EOF");
    };
    let (result, ()) =
        guarded(async { tokio::join!(client.cancel_order(&cancellation), server) }).await;
    let error = result.expect_err("truncated mutation must be ambiguous");
    assert_eq!(error.disposition(), OrderDisposition::Ambiguous);
    assert_eq!(error.client_order_id(), &id);
    assert_eq!(error.source_error().request_id(), Some("fixture-truncated"));
    assert!(matches!(
        error.source_error(),
        Error::HttpBodyUnreadable { status: 200, body_error, .. }
            if matches!(
                body_error.as_ref(),
                Error::Transport { category: TransportFailure::ResponseBodyFailed, .. }
            )
    ));
    assert_closed(&mut stream).await;
    assert!(
        limiter.try_acquire_exit().is_err(),
        "dispatched attempt remains charged"
    );
    let mut fresh = initial_config(&client, &listener).await;
    drop(client);
    assert_closed(&mut fresh).await;
}

#[tokio::test]
async fn oversized_response_retires_lease_but_preserves_status_and_cooldown() {
    let listener = listener().await;
    let client = fixture_builder(&listener)
        .response_limit(32)
        .build()
        .expect("fixture client");
    let mut stream = initial_config(&client, &listener).await;
    let server = async {
        config_request(&mut stream)
            .await
            .expect("reused config request");
        stream.get_mut().write_all(
            b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 100\r\nX-Request-ID: fixture-large\r\nRetry-After: 30\r\n\r\n",
        ).await.expect("oversized response headers");
    };
    let (result, ()) = guarded(async { tokio::join!(client.config(), server) }).await;
    let error = result.expect_err("response bound");
    assert_eq!(error.request_id(), Some("fixture-large"));
    assert!(matches!(
        error,
        Error::HttpBodyUnreadable { status: 429, retry_after: Some(delay), body_error, .. }
            if delay == Duration::from_secs(30)
                && matches!(body_error.as_ref(), Error::ResponseTooLarge { limit: 32, .. })
    ));
    assert_closed(&mut stream).await;

    tokio::time::pause();
    let refused = client
        .config()
        .await
        .expect_err("cooldown prevents next send");
    assert!(
        matches!(refused, Error::RateLimitExceeded { retry_after, .. } if retry_after > Duration::from_secs(20))
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    tokio::time::resume();
    let mut fresh = initial_config(&client, &listener).await;
    drop(client);
    assert_closed(&mut fresh).await;
}

#[test]
fn shared_client_moved_between_runtimes_reestablishes_transport() {
    let first_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("first caller runtime");
    let second_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("second caller runtime");

    // The fixture duplicates its listening handle so each runtime owns a
    // registration, and accepted sockets remain observable on their original runtime.
    let std_listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("fixture listener");
    std_listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let first_listener = first_runtime.block_on(async {
        TcpListener::from_std(std_listener.try_clone().expect("listener duplicate"))
            .expect("first runtime listener")
    });
    let second_listener = second_runtime
        .block_on(async { TcpListener::from_std(std_listener).expect("second runtime listener") });

    let client = fixture_client(&first_listener);
    let clone = client.clone();
    let mut first_stream = first_runtime.block_on(initial_config(&client, &first_listener));
    let mut second_stream = second_runtime.block_on(initial_config(&clone, &second_listener));
    first_runtime.block_on(assert_closed(&mut first_stream));

    // Once established on the second runtime, the slot is eligible there.
    let (result, ()) = second_runtime.block_on(guarded(async {
        tokio::join!(client.config(), serve_config(&mut second_stream))
    }));
    result.expect("same-runtime connection retained");
    drop(client);
    drop(clone);
    second_runtime.block_on(assert_closed(&mut second_stream));
}

async fn benchmark_reply(
    stream: &mut BufReader<TcpStream>,
    body: &str,
    close: bool,
    response_delay: Duration,
) {
    if !response_delay.is_zero() {
        tokio::time::sleep(response_delay).await;
    }
    let headers = if close { "Connection: close\r\n" } else { "" };
    reply(stream, body, headers).await;
    if close {
        stream.get_mut().shutdown().await.expect("fixture close");
    }
}

async fn benchmark_socket(
    mut stream: BufReader<TcpStream>,
    close: bool,
    response_delay: Duration,
) -> usize {
    let mut sent = 0;
    while config_request(&mut stream).await.is_some() {
        sent += 1;
        benchmark_reply(&mut stream, CONFIG_BODY, close, response_delay).await;
        if close {
            break;
        }
    }
    sent
}

#[derive(Default)]
struct BenchmarkCounts {
    connections: usize,
    sends: usize,
    peak_live: usize,
}

async fn benchmark_server(
    listener: &TcpListener,
    close: bool,
    response_delay: Duration,
    mut complete: oneshot::Receiver<()>,
) -> BenchmarkCounts {
    let mut active = FuturesUnordered::new();
    let mut counts = BenchmarkCounts::default();
    loop {
        tokio::select! {
            biased;
            Some(served) = active.next(), if !active.is_empty() => {
                counts.sends += served;
            }
            result = &mut complete => {
                result.expect("client teardown signal");
                break;
            }
            stream = accept(listener) => {
                counts.connections += 1;
                active.push(benchmark_socket(stream, close, response_delay));
                counts.peak_live = counts.peak_live.max(active.len());
            }
        }
    }
    // All remaining sockets observe EOF after the last client drops.
    while let Some(served) = active.next().await {
        counts.sends += served;
    }
    counts
}

async fn benchmark_http(close: bool, response_delay: Duration, overlap: usize) {
    const REQUESTS: usize = 80;
    let listener = listener().await;
    let config = RateLimitConfig::default()
        .with_auth(RateLimit::new(REQUESTS, Duration::from_secs(60)).expect("workload capacity"));
    let client = fixture_builder(&listener)
        .rate_limits(config)
        .build()
        .expect("benchmark client");
    let (done, finished) = oneshot::channel();
    let requests = async move {
        let started = Instant::now();
        let mut latencies = Vec::with_capacity(REQUESTS);
        for _ in 0..REQUESTS / overlap {
            let batch = (0..overlap).map(|_| {
                let caller = client.clone();
                async move {
                    let started = Instant::now();
                    caller.config().await.expect("benchmark config");
                    started.elapsed()
                }
            });
            latencies.extend(futures_util::future::join_all(batch).await);
        }
        let elapsed = started.elapsed();
        drop(client);
        done.send(()).expect("server owns teardown receiver");
        (elapsed, latencies)
    };
    let ((elapsed, mut latencies), counts) = guarded(async {
        tokio::join!(
            requests,
            benchmark_server(&listener, close, response_delay, finished)
        )
    })
    .await;
    assert_eq!(counts.sends, REQUESTS);
    assert_eq!(latencies.len(), REQUESTS);
    if close {
        assert_eq!(counts.connections, REQUESTS);
    } else {
        assert!(counts.connections < REQUESTS);
    }

    latencies.sort_unstable();
    let percentile = |percent: usize| latencies[(latencies.len() * percent).div_ceil(100) - 1];
    let throughput =
        f64::from(u32::try_from(REQUESTS).expect("workload size")) / elapsed.as_secs_f64();
    let mode = if close { "fresh" } else { "warm" };
    println!(
        "HTTP/1 {mode}, overlap={overlap}, delay={response_delay:?}: sends={}, accepted={}, peak_live={}, reused_sends={}, throughput={throughput:.1}/s, p50={:?}, p95={:?}, p99={:?}",
        counts.sends,
        counts.connections,
        counts.peak_live,
        counts.sends - counts.connections,
        percentile(50),
        percentile(95),
        percentile(99)
    );
}

/// Run manually with `cargo test --test rest_connection_reuse local_http_workload -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "explicitly invoked local wall-clock benchmark"]
async fn local_http_workload() {
    for delay in [Duration::ZERO, Duration::from_millis(2)] {
        for overlap in [1, 4] {
            benchmark_http(true, delay, overlap).await;
            benchmark_http(false, delay, overlap).await;
        }
    }
}

#[tokio::test]
async fn predispatch_nonce_refusal_refunds_admission_and_preserves_idle_slot() {
    let listener = listener().await;
    let limit = RateLimit::new(2, Duration::from_secs(60)).expect("auth limit");
    let limiter = RateLimiter::new(RateLimitConfig::default().with_auth(limit));
    let counter = AtomicUsize::new(0);
    let client = fixture_builder(&listener)
        .rate_limiter(limiter.clone())
        .nonce_source(move || {
            let count = counter.fetch_add(1, Ordering::Relaxed);
            if count == 1 {
                Ok(String::new())
            } else {
                Ok(format!("fixture-{count}"))
            }
        })
        .build()
        .expect("fixture client");
    let mut stream = initial_config(&client, &listener).await;
    assert!(matches!(
        client.config().await,
        Err(Error::Validation(ValidationError::Nonce))
    ));

    let server = async {
        let request = config_request(&mut stream)
            .await
            .expect("next valid request");
        assert_eq!(request.headers["x-signature-nonce"], "fixture-2");
        reply_config(&mut stream).await;
    };
    let (result, ()) = guarded(async { tokio::join!(client.config(), server) }).await;
    result.expect("refused nonce did not exhaust admission or discard clean idle slot");
    assert!(limiter.try_acquire(RateLimitKind::Auth).is_err());
}

#[tokio::test]
async fn unsolicited_bytes_after_accepted_response_retire_socket() {
    let listener = listener().await;
    let client = fixture_client(&listener);
    let server = async {
        let mut stream = accept(&listener).await;
        config_request(&mut stream).await.expect("config request");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{CONFIG_BODY}unexpected bytes",
            CONFIG_BODY.len()
        );
        stream
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .expect("valid response with unsolicited bytes");
        stream
    };
    let (result, mut stream) = guarded(async { tokio::join!(client.config(), server) }).await;
    result.expect("preserve accepted complete response evidence");
    assert_closed(&mut stream).await;
    let mut fresh = initial_config(&client, &listener).await;
    drop(client);
    assert_closed(&mut fresh).await;
}

#[tokio::test]
async fn reused_mutation_close_before_response_headers_is_ambiguous_and_charged() {
    let listener = listener().await;
    let limit = RateLimit::new(1, Duration::from_secs(60)).expect("mutation limit");
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_order_mutation(limit)
            .expect("mutation config"),
    );
    let client = fixture_builder(&listener)
        .rate_limiter(limiter.clone())
        .build()
        .expect("fixture client");
    let mut stream = authenticate(&client, &listener).await;
    let (id, cancellation) = cancel_request();
    let server = async {
        read_cancel(&mut stream).await;
        // The complete signed mutation has been received. Terminating this
        // connection cannot establish whether the venue acted on it.
        stream.get_mut().shutdown().await.expect("provider close");
    };
    let (result, ()) =
        guarded(async { tokio::join!(client.cancel_order(&cancellation), server) }).await;
    let error = result.expect_err("response headers absent");
    assert_eq!(error.disposition(), OrderDisposition::Ambiguous);
    assert_eq!(error.client_order_id(), &id);
    assert!(matches!(
        error.source_error(),
        Error::Transport {
            category: TransportFailure::ResponseHeadersFailed,
            ..
        }
    ));
    assert_closed(&mut stream).await;
    assert!(limiter.try_acquire_exit().is_err());

    let mut fresh = initial_config(&client, &listener).await;
    drop(client);
    assert_closed(&mut fresh).await;
}

struct MixedMeasurement {
    admission: Duration,
    exit: Duration,
}

struct MixedClient {
    client: Client,
    limiter: RateLimiter,
    exit_admitted_at: Arc<Mutex<Option<Instant>>>,
}

fn mixed_client(listener: &TcpListener) -> MixedClient {
    let limit = RateLimit::new(2, Duration::from_millis(30)).expect("mutation limit");
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_order_mutation(limit)
            .expect("mutation config")
            .with_exit_reserve(1)
            .expect("exit reserve"),
    );

    // A nonce is requested only after the rate permit is granted. Record the
    // fourth call's nonce time as the public callback boundary after admission.
    let exit_admitted_at = Arc::new(Mutex::new(None));
    let observed = Arc::clone(&exit_admitted_at);
    let counter = AtomicUsize::new(0);
    let client = fixture_builder(listener)
        .rate_limiter(limiter.clone())
        .nonce_source(move || {
            let index = counter.fetch_add(1, Ordering::Relaxed);
            if index == 3 {
                *observed.lock().expect("admission observation") = Some(Instant::now());
            }
            Ok(format!("mixed-{index}"))
        })
        .build()
        .expect("mixed workload client");
    MixedClient {
        client,
        limiter,
        exit_admitted_at,
    }
}

async fn mixed_authenticate(
    client: &Client,
    listener: &TcpListener,
    close: bool,
    response_delay: Duration,
) -> BufReader<TcpStream> {
    let auth_server = async {
        let mut stream = accept(listener).await;
        config_request(&mut stream).await.expect("authentication");
        benchmark_reply(&mut stream, CONFIG_BODY, close, response_delay).await;
        stream
    };
    let (auth, mut auth_stream) =
        guarded(async { tokio::join!(client.authenticate(), auth_server) }).await;
    auth.expect("fixture authorization");
    if close {
        assert_closed(&mut auth_stream).await;
    }

    auth_stream
}

async fn benchmark_mixed_sample(close: bool, queued: bool) -> MixedMeasurement {
    const RESPONSE_DELAY: Duration = Duration::from_millis(2);
    let listener = listener().await;
    let MixedClient {
        client,
        limiter,
        exit_admitted_at,
    } = mixed_client(&listener);
    let reader = client.clone();
    let exiting = client.clone();
    let auth_stream = mixed_authenticate(&client, &listener, close, RESPONSE_DELAY).await;
    let mut stalled = Box::pin(reader.config());
    let stalled_server = async {
        let mut stream = if close {
            drop(auth_stream);
            accept(&listener).await
        } else {
            auth_stream
        };
        config_request(&mut stream)
            .await
            .expect("stalled ordinary request");
        stream
    };
    let mut stalled_stream = guarded(async {
        tokio::select! {
            _ = &mut stalled => panic!("ordinary read must remain stalled"),
            stream = stalled_server => stream,
        }
    })
    .await;

    // A separate read completes while the first stays active, establishing an
    // eligible idle socket for the later exit in the persistent mode.
    let fast_server = async {
        let mut stream = accept(&listener).await;
        config_request(&mut stream).await.expect("overlapping read");
        benchmark_reply(&mut stream, CONFIG_BODY, close, RESPONSE_DELAY).await;
        stream
    };
    let (fast, mut fast_stream) = guarded(async {
        tokio::select! {
            _ = &mut stalled => panic!("ordinary read must remain stalled"),
            result = async { tokio::join!(client.config(), fast_server) } => result,
        }
    })
    .await;
    fast.expect("overlapping read response");
    if close {
        assert_closed(&mut fast_stream).await;
    }

    let (id, cancellation) = cancel_request();
    let exit_server = async {
        let mut stream = if close {
            drop(fast_stream);
            accept(&listener).await
        } else {
            fast_stream
        };
        read_cancel(&mut stream).await;
        benchmark_reply(
            &mut stream,
            r#"{"client_order_id":"fixture-order","order_id":"venue-fixture"}"#,
            close,
            RESPONSE_DELAY,
        )
        .await;
        stream
    };

    // All ordinary mutation capacity is occupied. An exit normally uses the
    // reserved permit. The queued variant also occupies that permit so the
    // exit waits for the rolling window while the ordinary read stays stalled.
    limiter
        .try_acquire(RateLimitKind::OrderMutation)
        .expect("ordinary budget");
    if queued {
        limiter.try_acquire_exit().expect("reserved exit budget");
    }
    let started = Instant::now();
    let (ack, mut exit_stream) = guarded(async {
        tokio::select! {
            _ = &mut stalled => panic!("ordinary read must remain stalled during exit"),
            result = async { tokio::join!(exiting.cancel_order(&cancellation), exit_server) } => result,
        }
    }).await;
    let exit = started.elapsed();
    assert_eq!(ack.expect("exit acknowledgment").client_order_id, id);
    let admission = exit_admitted_at
        .lock()
        .expect("admission observation")
        .expect("exit reached nonce source after admission")
        .duration_since(started);

    // Both variants release the stalled request only after the exit finishes.
    benchmark_reply(&mut stalled_stream, CONFIG_BODY, close, RESPONSE_DELAY).await;
    guarded(&mut stalled)
        .await
        .expect("stalled request finishes");
    drop(stalled);
    drop(reader);
    drop(exiting);
    drop(client);
    assert_closed(&mut stalled_stream).await;
    assert_closed(&mut exit_stream).await;
    MixedMeasurement { admission, exit }
}

async fn benchmark_mixed(close: bool, queued: bool) {
    const SAMPLES: usize = 20;
    let mut admissions = Vec::with_capacity(SAMPLES);
    let mut exits = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let sample = benchmark_mixed_sample(close, queued).await;
        admissions.push(sample.admission);
        exits.push(sample.exit);
    }
    admissions.sort_unstable();
    exits.sort_unstable();
    let percentile =
        |values: &[Duration], percent: usize| values[(values.len() * percent).div_ceil(100) - 1];
    let mode = if close { "fresh" } else { "warm" };
    println!(
        "HTTP/1 mixed {mode}, queued={queued}, samples={SAMPLES}, response_delay=2ms, mutation_window=30ms: admission_call_to_nonce p50={:?}, p95={:?}, p99={:?}; exit p50={:?}, p95={:?}, p99={:?}",
        percentile(&admissions, 50),
        percentile(&admissions, 95),
        percentile(&admissions, 99),
        percentile(&exits, 50),
        percentile(&exits, 95),
        percentile(&exits, 99)
    );
}

/// Run manually with `cargo test --test rest_connection_reuse local_http_mixed_workload -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "explicitly invoked local wall-clock exit/admission benchmark"]
async fn local_http_mixed_workload() {
    for queued in [false, true] {
        benchmark_mixed(true, queued).await;
        benchmark_mixed(false, queued).await;
    }
}
