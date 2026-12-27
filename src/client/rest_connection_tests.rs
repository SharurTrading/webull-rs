// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Local framing and TLS fixtures. The synthetic DER certificates and key are
//! public test material, never trusted by production. Certificate time is fixed.

use super::*;
use crate::{Client, Credentials, Endpoints, RateLimit, RateLimitConfig};
use rustls::{
    ClientConfig, ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime},
    time_provider::TimeProvider,
};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant as WallInstant,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::oneshot,
    task::JoinSet,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream as ServerTlsStream};

const CONFIG_BODY: &str = r#"{"token_check_enabled":false}"#;
const TEST_DEADLINE: Duration = Duration::from_secs(5);

#[test]
fn outbound_evidence_requires_full_body_and_final_flush() {
    let mut evidence = WriteEvidence::new(4);
    evidence.observe(b"POST /fixture HTTP/1.1\r\nContent-Length: 4\r");
    evidence.observe(b"\n\r");
    evidence.observe(b"\nab");
    evidence.flushed = true;
    assert!(
        !evidence.complete(),
        "an early response does not establish a complete request"
    );
    evidence.observe(b"cd");
    assert!(
        !evidence.complete(),
        "a subsequent write invalidates the previous flush"
    );
    evidence.flushed = true;
    assert!(evidence.complete());
    evidence.observe(b"unexpected");
    evidence.flushed = true;
    assert!(!evidence.complete());
}

#[test]
fn framing_and_io_failure_disqualify_even_flushed_requests() {
    let mut evidence = WriteEvidence::new(0);
    evidence.observe(b"GET /fixture HTTP/1.1\r\nHeader: a\r\r\n");
    evidence.flushed = true;
    assert!(!evidence.complete());
    evidence.observe(b"\r\n");
    evidence.flushed = true;
    assert!(evidence.complete());
    evidence.failed = true;
    assert!(!evidence.complete());
}

#[tokio::test]
async fn known_idle_eof_is_rejected_before_dispatch() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fixture listener");
    let (socket, accepted) = tokio::join!(
        TcpStream::connect(listener.local_addr().expect("address")),
        listener.accept()
    );
    let socket = socket.expect("fixture client socket");
    let (mut peer, _) = accepted.expect("fixture server socket");
    peer.shutdown().await.expect("fixture FIN");
    assert_eq!(socket.peek(&mut [0]).await.expect("fixture known EOF"), 0);
    let connected = Connected {
        socket: Socket::Plain(socket),
        runtime: current_runtime(),
    };
    let client = build_http_client(TEST_DEADLINE).expect("fixture HTTP client");
    let url = url::Url::parse(&format!(
        "http://{}/",
        listener.local_addr().expect("address")
    ))
    .expect("fixture URL");
    // Model a slot whose peer closed after it was parked; readiness above
    // makes the EOF positively observable at checkout.
    client.idle.lock().replace(IdleConnection {
        connection: connected,
        origin: url.origin(),
        parked_at: Instant::now(),
    });
    let (fresh, accepted) = tokio::time::timeout(TEST_DEADLINE, async {
        tokio::join!(
            client.checkout(&url, None, "fixture", Instant::now() + TEST_DEADLINE),
            listener.accept()
        )
    })
    .await
    .expect("known EOF creates one fresh connection");
    let Socket::Plain(fresh) = fresh.expect("fresh transport").socket else {
        panic!("plain fixture expected")
    };
    let (_fresh_peer, address) = accepted.expect("fresh accept");
    assert_eq!(fresh.local_addr().expect("fresh address"), address);
    assert_eq!(
        tokio::io::AsyncReadExt::read(&mut peer, &mut [0])
            .await
            .expect("retired idle EOF"),
        0
    );
}

#[tokio::test]
async fn exhausted_cooperative_budget_cannot_mask_known_idle_eof() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fixture listener");
    let (socket, accepted) = tokio::join!(
        TcpStream::connect(listener.local_addr().expect("fixture address")),
        listener.accept()
    );
    let socket = socket.expect("fixture client socket");
    let (mut peer, _) = accepted.expect("fixture server socket");
    peer.shutdown().await.expect("fixture FIN");
    tokio::spawn(async move {
        assert_eq!(socket.peek(&mut [0]).await.expect("known EOF readiness"), 0);
        let mut connected = Connected {
            socket: Socket::Plain(socket),
            runtime: current_runtime(),
        };
        while tokio::task::coop::has_budget_remaining() {
            tokio::task::coop::consume_budget().await;
        }
        assert!(
            !connected.idle_read_clear(),
            "a cooperative yield is not a checked idle socket"
        );
    })
    .await
    .expect("joined fixture task");
}

#[tokio::test]
async fn idle_connection_does_not_retain_the_completed_callers_waker() {
    use std::{
        future::Future as _,
        task::{Wake, Waker},
    };
    struct Caller(AtomicUsize);
    impl Wake for Caller {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fixture listener");
    let (socket, peer) = tokio::join!(
        TcpStream::connect(listener.local_addr().expect("address")),
        listener.accept()
    );
    let _peer = peer.expect("fixture peer");
    let mut connected = Connected {
        socket: Socket::Plain(socket.expect("fixture socket")),
        runtime: current_runtime(),
    };
    let caller = Arc::new(Caller(AtomicUsize::new(0)));
    let waker = Waker::from(Arc::clone(&caller));
    let mut probe = Box::pin(async { connected.idle_read_clear() });
    assert!(matches!(
        probe.as_mut().poll(&mut Context::from_waker(&waker)),
        Poll::Ready(true)
    ));
    drop(probe);
    drop(waker);
    assert_eq!(
        Arc::strong_count(&caller),
        1,
        "idle socket must not keep a caller task alive"
    );
    assert_eq!(caller.0.load(Ordering::Relaxed), 0);
}

#[derive(Debug)]
struct CertificateTime;
impl TimeProvider for CertificateTime {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_hours(499_656)))
    }
}

async fn tls_fixture() -> (Client, TcpListener, TlsAcceptor) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("fixture TLS listener");
    let ca = CertificateDer::from(include_bytes!("rest_connection_fixtures/ca.der").to_vec());
    let certificate =
        CertificateDer::from(include_bytes!("rest_connection_fixtures/server.der").to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        include_bytes!("rest_connection_fixtures/server-key.der").to_vec(),
    ));
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca).expect("synthetic CA must parse");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.time_provider = Arc::new(CertificateTime);
    tls.alpn_protocols.push(b"http/1.1".to_vec());
    let mut server = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("synthetic TLS server");
    server.time_provider = Arc::new(CertificateTime);
    server.alpn_protocols.push(b"http/1.1".to_vec());
    let mut client = Client::builder(
        Credentials::new("synthetic-tls-key", "synthetic-tls-secret").expect("fixture credentials"),
        Endpoints::custom(&format!(
            "https://{}",
            listener.local_addr().expect("fixture address")
        ))
        .expect("fixture endpoint"),
    )
    .request_timeout(TEST_DEADLINE)
    .admission_timeout(TEST_DEADLINE)
    .rate_limits(
        RateLimitConfig::default()
            .with_auth(RateLimit::new(10_000, Duration::from_secs(60)).expect("fixture budget")),
    )
    .build()
    .expect("fixture client");
    client.http.tls = TlsConnector::from(Arc::new(tls));
    (client, listener, TlsAcceptor::from(Arc::new(server)))
}

struct CapturedConfig {
    signature: String,
    timestamp: String,
}

async fn read_config(stream: &mut BufReader<ServerTlsStream<TcpStream>>) -> Option<CapturedConfig> {
    let mut line = String::new();
    match stream.read_line(&mut line).await {
        Ok(0) => return None,
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof && line.is_empty() => {
            return None;
        }
        result => {
            result.expect("TLS fixture reads request");
        }
    }
    assert_eq!(line, "GET /openapi/config HTTP/1.1\r\n");
    let mut signature = None;
    let mut timestamp = None;
    loop {
        line.clear();
        assert_ne!(
            stream
                .read_line(&mut line)
                .await
                .expect("TLS fixture reads header"),
            0
        );
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("x-signature") {
                signature = Some(value.trim().to_owned());
            } else if name.eq_ignore_ascii_case("x-timestamp") {
                timestamp = Some(value.trim().to_owned());
            }
        }
    }
    Some(CapturedConfig {
        signature: signature.expect("signed TLS request"),
        timestamp: timestamp.expect("signed timestamp"),
    })
}

async fn reply_config(stream: &mut BufReader<ServerTlsStream<TcpStream>>, close: bool) {
    let connection = if close { "Connection: close\r\n" } else { "" };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{connection}\r\n{CONFIG_BODY}",
        CONFIG_BODY.len()
    );
    stream
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .expect("TLS fixture sends config");
    stream
        .get_mut()
        .flush()
        .await
        .expect("TLS fixture flushes response");
}

#[tokio::test]
async fn authenticated_tls_socket_is_reused_with_distinct_signatures() {
    let (client, listener, acceptor) = tls_fixture().await;
    let server = async {
        let (socket, _) = listener
            .accept()
            .await
            .expect("fixture accepts one TCP connection");
        let tls = acceptor
            .accept(socket)
            .await
            .expect("one successful TLS handshake");
        assert_eq!(
            tls.get_ref().1.alpn_protocol(),
            Some(b"http/1.1".as_slice())
        );
        let mut stream = BufReader::new(tls);
        let first = read_config(&mut stream).await.expect("first request");
        reply_config(&mut stream, false).await;
        let second = read_config(&mut stream)
            .await
            .expect("second request on same TLS stream");
        assert_ne!(first.signature, second.signature);
        reply_config(&mut stream, true).await;
    };
    let calls = async {
        client.config().await.expect("initial config");
        client.clone().config().await.expect("warm config");
    };
    Box::pin(tokio::time::timeout(TEST_DEADLINE, async {
        tokio::join!(server, calls);
    }))
    .await
    .expect("one TCP/TLS connection carries both requests");
    assert!(
        client.http.idle.lock().is_none(),
        "Connection: close retires the lease"
    );
}

#[tokio::test]
async fn signed_timestamp_is_sampled_after_tls_preparation() {
    use crate::{Clock, Timestamp};
    use std::sync::atomic::AtomicI64;
    struct FixtureClock(AtomicI64);
    impl Clock for FixtureClock {
        fn now(&self) -> Timestamp {
            Timestamp::from_second(self.0.load(Ordering::SeqCst)).expect("fixture timestamp")
        }
    }
    let (mut client, listener, acceptor) = tls_fixture().await;
    let clock = Arc::new(FixtureClock(AtomicI64::new(1_700_000_000)));
    client.clock = Arc::clone(&clock) as Arc<dyn Clock>;
    let server = async {
        let (socket, _) = listener.accept().await.expect("TLS connection started");
        clock.0.store(1_700_000_060, Ordering::SeqCst);
        let tls = acceptor.accept(socket).await.expect("TLS handshake");
        let mut stream = BufReader::new(tls);
        let request = read_config(&mut stream)
            .await
            .expect("signed config request");
        assert_eq!(request.timestamp, "2023-11-14T22:14:20Z");
        reply_config(&mut stream, true).await;
    };
    let (response, ()) = Box::pin(tokio::time::timeout(TEST_DEADLINE, async {
        tokio::join!(client.config(), server)
    }))
    .await
    .expect("fixture completes");
    response.expect("config response");
}

#[tokio::test]
async fn authority_superseded_after_checkout_refuses_without_dispatch_and_refunds() {
    use crate::{Clock, RateLimitKind, RateLimiter, Timestamp};
    use tokio::io::AsyncReadExt as _;
    struct ClearingClock(Mutex<Option<Client>>);
    impl Clock for ClearingClock {
        fn now(&self) -> Timestamp {
            let client = self.0.lock().take();
            if let Some(client) = client {
                client.clear_access_token();
            }
            Timestamp::from_second(1_700_000_000).expect("fixture timestamp")
        }
    }
    let (mut client, listener, acceptor) = tls_fixture().await;
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_account_list(RateLimit::new(1, Duration::from_secs(60)).expect("fixture limit")),
    );
    client.rate_limiter = limiter.clone();
    let server = async {
        let (socket, _) = listener.accept().await.expect("fixture connection");
        let tls = acceptor.accept(socket).await.expect("fixture TLS");
        let mut stream = BufReader::new(tls);
        read_config(&mut stream)
            .await
            .expect("tokenless auth config");
        reply_config(&mut stream, false).await;
        stream
    };
    let (auth, mut stream) = Box::pin(tokio::time::timeout(TEST_DEADLINE, async {
        tokio::join!(client.authenticate(), server)
    }))
    .await
    .expect("fixture authenticates");
    auth.expect("tokenless authorization");
    assert!(client.http.idle.lock().is_some());
    // The client clone uses the original clock. The injected clock clears the
    // current authorization while the product request samples its timestamp.
    client.clock = Arc::new(ClearingClock(Mutex::new(Some(client.clone()))));
    assert!(matches!(
        client.account_list().await,
        Err(Error::AuthenticationRequired)
    ));
    let mut received = [0_u8; 1];
    let read = tokio::time::timeout(TEST_DEADLINE, stream.read(&mut received))
        .await
        .expect("discarded lease closes");
    assert!(
        matches!(read, Ok(0))
            || read.is_err_and(|error| error.kind() == io::ErrorKind::UnexpectedEof)
    );
    assert!(client.http.idle.lock().is_none());
    assert!(limiter.try_acquire(RateLimitKind::AccountList).is_ok());
}

#[derive(Default)]
struct WorkloadCounts {
    accepted: AtomicUsize,
    live: AtomicUsize,
    peak: AtomicUsize,
    requests: AtomicUsize,
}

async fn tls_workload_server(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    close: bool,
    mut stop: oneshot::Receiver<()>,
    counts: Arc<WorkloadCounts>,
) {
    let mut sessions = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stop => break,
            accepted = listener.accept() => {
                let (socket, _) = accepted.expect("workload TCP accept");
                let acceptor = acceptor.clone();
                let counts = Arc::clone(&counts);
                counts.accepted.fetch_add(1, Ordering::Relaxed);
                let live = counts.live.fetch_add(1, Ordering::Relaxed) + 1;
                counts.peak.fetch_max(live, Ordering::Relaxed);
                sessions.spawn(async move {
                    let tls = acceptor.accept(socket).await.expect("workload TLS handshake");
                    let mut stream = BufReader::new(tls);
                    while read_config(&mut stream).await.is_some() {
                        counts.requests.fetch_add(1, Ordering::Relaxed);
                        tokio::time::sleep(Duration::from_millis(2)).await;
                        reply_config(&mut stream, close).await;
                        if close { break; }
                    }
                    counts.live.fetch_sub(1, Ordering::Relaxed);
                    // A closed client may already have retired the socket.
                    let _ = stream.get_mut().shutdown().await;
                });
            }
            result = sessions.join_next(), if !sessions.is_empty() => {
                result.expect("fixture session").expect("session task joined");
            }
        }
    }
    while let Some(result) = sessions.join_next().await {
        result.expect("session task joined");
    }
}

// Local comparative workload. No provider access or timing pass/fail threshold.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "local comparative timing workload; run explicitly with --ignored --nocapture"]
async fn compare_fresh_and_warm_tls_transport() {
    for concurrency in [1, 4] {
        for close in [true, false] {
            let (client, listener, acceptor) = tls_fixture().await;
            let counts = Arc::new(WorkloadCounts::default());
            let (stop, stopped) = oneshot::channel();
            let server = tokio::spawn(tls_workload_server(
                listener,
                acceptor,
                close,
                stopped,
                Arc::clone(&counts),
            ));
            let started = WallInstant::now();
            let mut latencies = Vec::with_capacity(64);
            for _ in 0..(64 / concurrency) {
                let batch = (0..concurrency).map(|_| async {
                    let start = WallInstant::now();
                    client.config().await.expect("workload config");
                    start.elapsed()
                });
                latencies.extend(futures_util::future::join_all(batch).await);
            }
            let elapsed = started.elapsed();
            drop(client);
            stop.send(()).expect("workload server stop");
            tokio::time::timeout(TEST_DEADLINE, server)
                .await
                .expect("workload joins within test bound")
                .expect("server joins");
            assert_eq!(counts.requests.load(Ordering::Relaxed), 64);
            assert_eq!(counts.live.load(Ordering::Relaxed), 0);
            latencies.sort_unstable();
            let percentile = |p: usize| latencies[(latencies.len() * p).div_ceil(100) - 1];
            println!(
                "TLS {} concurrency={concurrency} connections={} peak={} requests=64 throughput={:.1}/s p50={:?} p95={:?} p99={:?}",
                if close { "fresh" } else { "warm" },
                counts.accepted.load(Ordering::Relaxed),
                counts.peak.load(Ordering::Relaxed),
                64.0 / elapsed.as_secs_f64(),
                percentile(50),
                percentile(95),
                percentile(99)
            );
        }
    }
}

#[cfg(feature = "live-tests")]
fn probe_env_value(
    value: Result<String, std::env::VarError>,
) -> Result<Option<Zeroizing<String>>, &'static str> {
    match value {
        Ok(value) => Ok(Some(Zeroizing::new(value))),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(value)) => {
            drop(Zeroizing::new(value.into_encoded_bytes()));
            Err("invalid local credential encoding; contents withheld")
        }
    }
}

#[cfg(feature = "live-tests")]
fn redacted_dotenv_error(error: dotenvy::Error) -> &'static str {
    match error {
        dotenvy::Error::LineParse(line, _) => drop(Zeroizing::new(line)),
        dotenvy::Error::EnvVar(value) => {
            let _ = probe_env_value(Err(value));
        }
        _ => {}
    }
    "could not read local credentials; contents withheld"
}

#[cfg(feature = "live-tests")]
fn probe_credentials() -> Result<(Zeroizing<String>, Zeroizing<String>), &'static str> {
    use std::{collections::BTreeMap, env};
    let env_alias = |primary, alternate| match probe_env_value(env::var(primary))? {
        Some(value) => Ok(Some(value)),
        None => probe_env_value(env::var(alternate)),
    };
    let key = env_alias("WEBULL_KEY", "WEBULL_APP_KEY")?;
    let secret = env_alias("WEBULL_SECRET", "WEBULL_APP_SECRET")?;
    let mut values = BTreeMap::new();
    if key.is_none() || secret.is_none() {
        match dotenvy::dotenv_iter() {
            Ok(entries) => {
                for entry in entries {
                    let (name, value) = entry.map_err(redacted_dotenv_error)?;
                    let value = Zeroizing::new(value);
                    if matches!(
                        name.as_str(),
                        "WEBULL_KEY" | "WEBULL_APP_KEY" | "WEBULL_SECRET" | "WEBULL_APP_SECRET"
                    ) {
                        values.entry(name).or_insert(value);
                    }
                }
            }
            Err(error) if error.not_found() => {}
            Err(error) => return Err(redacted_dotenv_error(error)),
        }
    }
    let key = key
        .or_else(|| {
            values
                .remove("WEBULL_KEY")
                .or_else(|| values.remove("WEBULL_APP_KEY"))
        })
        .ok_or("supply Webull app key")?;
    let secret = secret
        .or_else(|| {
            values
                .remove("WEBULL_SECRET")
                .or_else(|| values.remove("WEBULL_APP_SECRET"))
        })
        .ok_or("supply Webull app secret")?;
    Ok((key, secret))
}

#[cfg(all(feature = "live-tests", unix))]
#[test]
fn malformed_probe_credential_errors_are_redacted() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let invalid = OsString::from_vec(b"synthetic-local-secret\xff".to_vec());
    let error = probe_env_value(Err(std::env::VarError::NotUnicode(invalid)))
        .expect_err("malformed encoding must fail");
    assert_eq!(
        error,
        "invalid local credential encoding; contents withheld"
    );
    let error = redacted_dotenv_error(dotenvy::Error::LineParse(
        "synthetic-local-secret".to_owned(),
        0,
    ));
    assert_eq!(error, "could not read local credentials; contents withheld");
}

#[cfg(feature = "live-tests")]
#[test]
#[ignore = "explicit read-only AU configuration probe with operator-supplied credentials"]
fn live_au_configuration_connection_reuse() {
    use crate::{Environment, Region, StaticResolver};
    use std::net::ToSocketAddrs as _;

    let (key, secret) = probe_credentials().expect("read-only probe credentials");
    let endpoints = Endpoints::new(Region::Au, Environment::Production).expect("AU endpoints");
    let url = url::Url::parse(endpoints.api_base()).expect("AU endpoint URL");
    let host = url.host_str().expect("AU endpoint hostname");
    let addresses = (host, 443)
        .to_socket_addrs()
        .expect("caller DNS resolver")
        .map(|address| address.ip())
        .collect();
    let resolver = StaticResolver::new()
        .with_host(host, addresses)
        .expect("caller static resolver");
    let client = Client::builder(
        Credentials::new(&key, &secret).expect("valid credentials"),
        endpoints,
    )
    .resolver(resolver)
    .build()
    .expect("AU client");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("caller runtime");
    let idle_evidence = || {
        let idle = client.http.idle.lock();
        let Socket::Tls(stream) = &idle.as_ref()?.connection.socket else {
            return None;
        };
        let (tcp, tls) = stream.get_ref();
        // Compare connection tuples within the probe. Addresses and TLS peer
        // metadata are neither printed nor persisted.
        let local = tcp.local_addr().ok()?;
        let peer = tcp.peer_addr().ok()?;
        Some(((local, peer), tls.alpn_protocol() == Some(b"http/1.1")))
    };
    runtime.block_on(async {
        assert!(client.config().await.is_ok(), "first signed read-only config failed");
        let first = idle_evidence();
        assert!(client.config().await.is_ok(), "second signed read-only config failed");
        let second = idle_evidence();
        let reused = first.zip(second).is_some_and(|(first, second)| first.0 == second.0);
        println!("AU production config: two successful reads, first cached={}, second cached={}, observed same socket={}, explicit HTTP/1.1 ALPN={}", first.is_some(), second.is_some(), reused, second.is_some_and(|entry| entry.1));
    });
}

#[tokio::test]
async fn early_response_preserves_evidence_but_discards_incomplete_request_socket() {
    use crate::{
        RateLimitKind,
        client::transport::{AdmissionClass, SignedRequest, TransportContext, execute_signed},
    };
    use http::Method;
    use std::collections::BTreeMap;
    use tokio::net::TcpSocket;

    // Small bounded send/receive windows ensure a large known-length body
    // cannot finish while the peer reads only its header and responds early.
    let listener = TcpSocket::new_v4().expect("listener socket");
    listener
        .set_recv_buffer_size(4096)
        .expect("bounded fixture receive buffer");
    listener
        .bind("127.0.0.1:0".parse().expect("fixture address"))
        .expect("bind fixture");
    let listener = listener.listen(4).expect("listen fixture");
    let address = listener.local_addr().expect("fixture address");
    let socket = TcpSocket::new_v4().expect("client socket");
    socket
        .set_send_buffer_size(4096)
        .expect("bounded fixture send buffer");
    let (socket, peer) = tokio::join!(socket.connect(address), listener.accept());
    let connected = Connected {
        socket: Socket::Plain(socket.expect("fixture socket")),
        runtime: current_runtime(),
    };
    let (peer, _) = peer.expect("fixture accept");
    let client = Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret").expect("fixture credentials"),
        Endpoints::custom(&format!("http://{address}/")).expect("fixture endpoint"),
    )
    .request_timeout(TEST_DEADLINE)
    .build()
    .expect("fixture client");
    let origin = url::Url::parse(client.endpoints().api_base())
        .expect("fixture URL")
        .origin();
    client.http.park(connected, origin);
    assert!(client.http.idle.lock().is_some());
    let context = TransportContext {
        credentials: &client.credentials,
        endpoints: &client.endpoints,
        signature_algorithm: client.signature_algorithm,
        http: &client.http,
        resolver: None,
        extra_headers: &[],
        retain_failure_body: false,
        response_limit: 1024,
        rate_limiter: &client.rate_limiter,
        clock: client.clock.as_ref(),
        nonce_source: client.nonce_source.as_ref(),
        access_token: None,
        pre_send_authority: None,
    };
    let query = BTreeMap::new();
    let body_len = 2 * 1024 * 1024;
    let permit = client
        .rate_limiter
        .acquire_until(RateLimitKind::Auth, Instant::now() + TEST_DEADLINE)
        .await
        .expect("admission");
    let request = SignedRequest {
        guard: None,
        operation: "early_response_fixture",
        admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
        method: Method::POST,
        path: "/auth/tokens/check",
        version: "v3",
        extra_headers: &[],
        retain_failure_body: false,
        query: &query,
        body: Some(Zeroizing::new(vec![b'x'; body_len])),
    };
    let server = send_early_response(peer, body_len);
    let (result, _peer) = tokio::time::timeout(
        TEST_DEADLINE,
        Box::pin(async { tokio::join!(execute_signed(&context, request, permit), server) }),
    )
    .await
    .expect("early response completes without waiting for body drain");
    let response = result.expect("complete early HTTP evidence");
    assert_eq!(response.status(), 200);
    assert_eq!(response.body(), b"{}");
    assert!(
        client.http.idle.lock().is_none(),
        "incomplete outgoing request is never pooled"
    );
}

async fn send_early_response(peer: TcpStream, body_len: usize) -> BufReader<TcpStream> {
    let mut stream = BufReader::new(peer);
    let mut line = String::new();
    let mut content_length = None;
    loop {
        line.clear();
        assert_ne!(
            stream
                .read_line(&mut line)
                .await
                .expect("fixture reads header"),
            0
        );
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .expect("fixture content length"),
            );
        }
    }
    assert_eq!(content_length, Some(body_len));
    assert!(stream.buffer().len() < body_len);
    stream
        .get_mut()
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
        .await
        .expect("early response");
    // Keep the original socket open without consuming further request bytes
    // until the client's request has completed and its lease is retired.
    stream
}
