// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Caller-polled HTTP/2 connection driver. No connection task is spawned and
//! dependency tracing is scoped off on every protocol call/poll.

use std::{
    future::{Future, poll_fn},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use http::{HeaderMap, Method, Request, Version, header};
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
use zeroize::Zeroizing;

use super::{
    endpoint::TradeEventEndpoint,
    error::TradeEventError,
    model::{SecretText, TradeEventChannel},
    protocol,
};
use crate::{
    Client, Clock, Timestamp, VenueMessage,
    core::{ConnectSocketError, connect_socket, wire},
    trading_account::AccountId,
};

const CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);
const ERROR_BODY_LIMIT: usize = 1024 * 1024;

type Result<T> = std::result::Result<T, TradeEventError>;
trait Socket: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Socket for T {}
type H2Connection = h2::client::Connection<Box<dyn Socket>, Bytes>;

fn quiet<T>(operation: impl FnOnce() -> T) -> T {
    tracing::dispatcher::with_default(&tracing::Dispatch::none(), operation)
}

// H2 stream references trace during Drop. A scoped owner ensures that all
// destruction, including a future cancelled before its first poll, happens
// beneath the same no-op dispatch as protocol calls. No guard crosses await.
struct Quiet<T>(Option<T>);
impl<T> Quiet<T> {
    fn new(value: T) -> Self {
        Self(Some(value))
    }
    fn get_mut(&mut self) -> Result<&mut T> {
        self.0.as_mut().ok_or(TradeEventError::TransportInvariant)
    }
}
impl<T> Drop for Quiet<T> {
    fn drop(&mut self) {
        quiet(|| drop(self.0.take()));
    }
}

async fn quiet_future<F: Future>(mut future: Quiet<Pin<Box<F>>>) -> Result<F::Output> {
    let future = future.get_mut()?;
    Ok(poll_fn(|context| quiet(|| future.as_mut().poll(context))).await)
}

#[derive(Clone, Copy)]
enum DriverEnd {
    Closed,
    Io(std::io::ErrorKind),
    Failed(Option<u32>),
}
impl DriverEnd {
    const fn error(self) -> TradeEventError {
        match self {
            Self::Closed => TradeEventError::StreamEnded,
            Self::Io(kind) => TradeEventError::Io { kind },
            Self::Failed(reason) => TradeEventError::Http2 { reason },
        }
    }
}

struct Driver {
    connection: Quiet<H2Connection>,
    ended: Option<DriverEnd>,
}
impl Driver {
    fn new(connection: H2Connection) -> Self {
        Self {
            connection: Quiet::new(connection),
            ended: None,
        }
    }
    fn poll(&mut self, context: &mut Context<'_>) {
        if let Some(connection) = self.connection.0.as_mut()
            && let Poll::Ready(result) = quiet(|| Pin::new(connection).poll(context))
        {
            self.ended = Some(match result {
                Ok(()) => DriverEnd::Closed,
                Err(error) => error.get_io().map_or_else(
                    || DriverEnd::Failed(error.reason().map(u32::from)),
                    |error| DriverEnd::Io(error.kind()),
                ),
            });
            quiet(|| drop(self.connection.0.take()));
        }
    }
    async fn work<T>(
        &mut self,
        mut future: Quiet<Pin<Box<impl Future<Output = std::result::Result<T, h2::Error>>>>>,
    ) -> Result<T> {
        let future = future.get_mut()?;
        poll_fn(|context| {
            self.poll(context);
            match quiet(|| future.as_mut().poll(context)) {
                Poll::Ready(result) => Poll::Ready(result.map_err(TradeEventError::from)),
                Poll::Pending => self
                    .ended
                    .map_or(Poll::Pending, |ended| Poll::Ready(Err(ended.error()))),
            }
        })
        .await
    }
}

pub(super) enum Chunk {
    Data {
        bytes: Bytes,
        flow_failure: Option<TradeEventError>,
    },
    End(Option<HeaderMap>),
}

pub(super) struct Transport {
    driver: Driver,
    receive: Quiet<h2::RecvStream>,
    send: Quiet<h2::SendStream<Bytes>>,
    response: ResponseEvidence,
    clock: Arc<dyn Clock>,
}

struct ResponseEvidence {
    status: u16,
    request_id: Option<VenueMessage>,
    retry_after: Option<Duration>,
}

impl ResponseEvidence {
    fn observe(
        status: u16,
        headers: &HeaderMap,
        now: Timestamp,
        apply_cooldown: impl FnOnce(Duration),
    ) -> Self {
        let retry_after = retry_after(headers, now);
        // Observe cooldown before interpreting any body or trailers-only gRPC
        // status. Even HTTP 200 can end a subscription with a provider refusal.
        if let Some(delay) = retry_after {
            apply_cooldown(delay);
        }
        Self {
            status,
            request_id: request_id(headers),
            retry_after,
        }
    }
}

#[derive(Default)]
struct TrailerEvidence {
    request_id: Option<VenueMessage>,
    retry_after: Option<Duration>,
}

impl TrailerEvidence {
    fn observe(
        trailers: Option<&HeaderMap>,
        now: Timestamp,
        apply_cooldown: impl FnOnce(Duration),
    ) -> Self {
        let evidence = trailers.map_or_else(Self::default, |headers| Self {
            request_id: request_id(headers),
            retry_after: retry_after(headers, now),
        });
        if let Some(delay) = evidence.retry_after {
            apply_cooldown(delay);
        }
        evidence
    }
}

async fn socket(client: &Client, endpoint: &TradeEventEndpoint) -> Result<Box<dyn Socket>> {
    let url = &endpoint.0;
    let tcp = connect_socket(url, client.resolver())
        .await
        .map_err(|error| match error {
            ConnectSocketError::InvalidEndpoint => TradeEventError::InvalidEndpoint,
            ConnectSocketError::Resolution(error) => TradeEventError::Resolution(error),
            ConnectSocketError::Io(kind) => TradeEventError::Io { kind },
        })?;
    if url.scheme() == "http" {
        return Ok(Box::new(tcp));
    }
    let host = url.host().ok_or(TradeEventError::InvalidEndpoint)?;
    let name = match host {
        url::Host::Domain(domain) => rustls::pki_types::ServerName::try_from(domain.to_owned())
            .map_err(|_| TradeEventError::InvalidEndpoint)?,
        url::Host::Ipv4(address) => std::net::IpAddr::V4(address).into(),
        url::Host::Ipv6(address) => std::net::IpAddr::V6(address).into(),
    };
    let roots = webpki_roots::TLS_SERVER_ROOTS
        .iter()
        .cloned()
        .collect::<rustls::RootCertStore>();
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| TradeEventError::Tls)?
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tls = connector
        .connect(name, tcp)
        .await
        .map_err(|_| TradeEventError::Tls)?;
    if tls.get_ref().1.alpn_protocol() != Some(b"h2".as_slice()) {
        return Err(TradeEventError::Tls);
    }
    Ok(Box::new(tls))
}

fn request_id(headers: &HeaderMap) -> Option<VenueMessage> {
    headers
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(|value| VenueMessage::new(value.to_owned()))
}
fn retry_after(headers: &HeaderMap, now: Timestamp) -> Option<Duration> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = jiff::fmt::rfc2822::parse(value).ok()?.timestamp();
    if at <= now {
        return Some(Duration::ZERO);
    }
    Duration::try_from(at.duration_since(now)).ok()
}

fn grpc_status(
    headers: Option<&HeaderMap>,
    response: ResponseEvidence,
    trailers: TrailerEvidence,
) -> TradeEventError {
    let status = headers
        .and_then(|headers| headers.get("grpc-status"))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u32>().ok());
    let Some(status) = status else {
        return TradeEventError::MissingGrpcStatus {
            http_status: response.status,
            request_id: response.request_id,
            retry_after: response.retry_after,
            trailer_request_id: trailers.request_id,
            trailer_retry_after: trailers.retry_after,
        };
    };
    let message = headers
        .and_then(|headers| headers.get("grpc-message"))
        .and_then(|value| value.to_str().ok())
        .map(|value| VenueMessage::new(value.to_owned()));
    TradeEventError::GrpcStatus {
        status,
        message,
        http_status: response.status,
        request_id: response.request_id,
        retry_after: response.retry_after,
        trailer_request_id: trailers.request_id,
        trailer_retry_after: trailers.retry_after,
    }
}

fn validate_success(channel: TradeEventChannel, status: u16, headers: &HeaderMap) -> Result<()> {
    let content = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim);
    let valid = match channel {
        TradeEventChannel::Grpc => {
            matches!(content, Some("application/grpc" | "application/grpc+proto"))
        }
        TradeEventChannel::Sse => {
            content.is_some_and(|value| value.eq_ignore_ascii_case("text/event-stream"))
        }
    };
    if !valid {
        return Err(TradeEventError::ContentType {
            status,
            request_id: request_id(headers),
        });
    }
    Ok(())
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(alias = "code")]
    error_code: Option<SecretText>,
    message: Option<SecretText>,
}

impl Transport {
    pub(super) async fn open(
        client: &Client,
        endpoint: &TradeEventEndpoint,
        channel: TradeEventChannel,
        accounts: &[AccountId],
        apply_cooldown: impl Fn(Duration) + Send,
    ) -> Result<Self> {
        let authority = client.event_authority()?;
        let (sender, connection) = timeout(CONNECTION_TIMEOUT, async {
            let io = socket(client, endpoint).await?;
            let handshake = quiet(|| {
                let mut builder = h2::client::Builder::new();
                builder.enable_push(false).header_table_size(0);
                builder.handshake::<_, Bytes>(io)
            });
            quiet_future(Quiet::new(Box::pin(handshake)))
                .await?
                .map_err(TradeEventError::from)
        })
        .await
        .map_err(|_| TradeEventError::ConnectionTimeout)??;
        let mut driver = Driver::new(connection);
        let ready = Quiet::new(Box::pin(quiet(|| sender.ready())));
        let mut sender = Quiet::new(
            timeout(HEADER_TIMEOUT, driver.work(ready))
                .await
                .map_err(|_| TradeEventError::ConnectionTimeout)??,
        );
        client.check_event_authority(&authority)?;
        let clock = client.event_clock();
        let timestamp = clock.now();
        let signed_body = protocol::encode_request(channel, accounts, timestamp)?;
        let headers =
            client.event_headers(&signed_body, timestamp, channel == TradeEventChannel::Sse)?;
        let body = if channel == TradeEventChannel::Grpc {
            let framed = protocol::grpc_frame(&signed_body)?;
            drop(signed_body);
            framed
        } else {
            signed_body
        };
        let uri = endpoint
            .0
            .join(channel.path())
            .map_err(|_| TradeEventError::InvalidEndpoint)?;
        let mut request = Request::builder()
            .method(Method::POST)
            .version(Version::HTTP_2)
            .uri(uri.as_str())
            .body(())
            .map_err(|_| TradeEventError::InvalidEndpoint)?;
        *request.headers_mut() = headers;
        // Recheck the same original authority immediately before delivering
        // the one authenticated request to a ready H2 connection.
        client.check_event_authority(&authority)?;
        let (response, send) = quiet(|| {
            sender
                .get_mut()?
                .send_request(request, false)
                .map_err(TradeEventError::from)
        })?;
        let response = Quiet::new(Box::pin(response));
        let mut send = Quiet::new(send);
        quiet(|| {
            send.get_mut()?
                .send_data(Bytes::from_owner(body), true)
                .map_err(TradeEventError::from)
        })?;
        drop(sender);
        let response = timeout(HEADER_TIMEOUT, driver.work(response))
            .await
            .map_err(|_| TradeEventError::HeadersTimeout)??;
        let (parts, receive) = quiet(|| response.into_parts());
        let status = parts.status.as_u16();
        let response =
            ResponseEvidence::observe(status, &parts.headers, clock.now(), &apply_cooldown);
        let mut transport = Self {
            driver,
            receive: Quiet::new(receive),
            send,
            response,
            clock,
        };
        if status != 200 {
            return Err(transport.http_failure(apply_cooldown).await);
        }
        // A final grpc-status can arrive in initial headers (trailers-only).
        if channel == TradeEventChannel::Grpc && parts.headers.contains_key("grpc-status") {
            return Err(grpc_status(
                Some(&parts.headers),
                transport.response,
                TrailerEvidence::default(),
            ));
        }
        validate_success(channel, status, &parts.headers)?;
        Ok(transport)
    }

    async fn http_failure(&mut self, apply_cooldown: impl FnOnce(Duration)) -> TradeEventError {
        let operation = async {
            let mut body = Zeroizing::new(Vec::new());
            loop {
                match self.next_chunk().await? {
                    Chunk::Data {
                        bytes,
                        flow_failure,
                    } => {
                        if body
                            .len()
                            .checked_add(bytes.len())
                            .is_none_or(|length| length > ERROR_BODY_LIMIT)
                        {
                            return Err(TradeEventError::Allocation);
                        }
                        protocol::append(&mut body, &bytes)?;
                        if let Some(error) = flow_failure {
                            return Err(error);
                        }
                    }
                    Chunk::End(trailers) => {
                        let evidence = TrailerEvidence::observe(
                            trailers.as_ref(),
                            self.clock.now(),
                            apply_cooldown,
                        );
                        return Ok((body, evidence));
                    }
                }
            }
        };
        let (body, trailers) = match timeout(ERROR_BODY_TIMEOUT, operation).await {
            Ok(Ok((body, trailers))) => (Some(body), trailers),
            _ => (None, TrailerEvidence::default()),
        };
        let parsed = body
            .as_ref()
            .and_then(|body| serde_json::from_slice::<wire::Object<ErrorBody>>(body).ok())
            .map(|object| object.0);
        let (provider_code, message) = parsed.map_or((None, None), |body| {
            (
                body.error_code.map(SecretText::into_message),
                body.message.map(SecretText::into_message),
            )
        });
        TradeEventError::Http {
            status: self.response.status,
            request_id: self.response.request_id.take(),
            retry_after: self.response.retry_after,
            trailer_request_id: trailers.request_id.map(Box::new),
            trailer_retry_after: trailers.retry_after,
            provider_code,
            message,
            body_complete: body.is_some(),
        }
    }

    pub(super) async fn next_chunk(&mut self) -> Result<Chunk> {
        let receive = self.receive.get_mut()?;
        let data = poll_fn(|context| {
            self.driver.poll(context);
            match quiet(|| receive.poll_data(context)) {
                Poll::Ready(data) => Poll::Ready(Ok(data)),
                Poll::Pending => self
                    .driver
                    .ended
                    .map_or(Poll::Pending, |end| Poll::Ready(Err(end.error()))),
            }
        })
        .await?;
        if let Some(data) = data {
            let bytes = data?;
            let flow_failure = quiet(|| receive.flow_control().release_capacity(bytes.len()))
                .err()
                .map(TradeEventError::from);
            return Ok(Chunk::Data {
                bytes,
                flow_failure,
            });
        }
        let trailers = poll_fn(|context| {
            self.driver.poll(context);
            match quiet(|| receive.poll_trailers(context)) {
                Poll::Ready(trailers) => Poll::Ready(trailers.map_err(TradeEventError::from)),
                Poll::Pending => self
                    .driver
                    .ended
                    .map_or(Poll::Pending, |end| Poll::Ready(Err(end.error()))),
            }
        })
        .await?;
        Ok(Chunk::End(trailers))
    }

    pub(super) fn end_error(
        &mut self,
        channel: TradeEventChannel,
        trailers: Option<&HeaderMap>,
        apply_cooldown: impl FnOnce(Duration),
    ) -> TradeEventError {
        match channel {
            TradeEventChannel::Sse => TradeEventError::StreamEnded,
            TradeEventChannel::Grpc => {
                let trailer_evidence =
                    TrailerEvidence::observe(trailers, self.clock.now(), apply_cooldown);
                let response = ResponseEvidence {
                    status: self.response.status,
                    request_id: self.response.request_id.take(),
                    retry_after: self.response.retry_after,
                };
                grpc_status(trailers, response, trailer_evidence)
            }
        }
    }

    /// Send `RST_STREAM` when possible and poll it once. Dropping the owned
    /// connection closes the underlying socket even if the peer was blocked.
    pub(super) async fn close(mut self) -> Result<()> {
        let send = self.send.get_mut()?;
        quiet(|| send.send_reset(h2::Reason::CANCEL));
        poll_fn(|context| {
            self.driver.poll(context);
            Poll::Ready(())
        })
        .await;
        Ok(())
    }
}
