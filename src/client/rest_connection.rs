// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Exclusive, caller-polled REST transport leases and one idle socket per client.

use std::{
    io::{self, IoSlice},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Duration,
};

use parking_lot::Mutex;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    runtime::{Handle, Id},
    task::coop,
    time::{Instant, timeout_at},
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use zeroize::Zeroizing;

use crate::core::{
    AddressResolver, ConfigurationError, ConnectSocketError, Error, TransportFailure,
    connect_socket,
};

const IDLE_ELIGIBILITY: Duration = Duration::from_secs(15);

/// The idle slot belongs to the built client, including all its clones. The
/// mutex only moves socket ownership; no I/O or destruction occurs under it.
#[derive(Clone)]
pub(super) struct HttpClient {
    tls: TlsConnector,
    pub(super) timeout: Duration,
    idle: Arc<Mutex<Option<IdleConnection>>>,
}

struct IdleConnection {
    connection: Connected,
    origin: url::Origin,
    parked_at: Instant,
}

pub(super) struct Connected {
    socket: Socket,
    runtime: Option<Id>,
}

enum Socket {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl Socket {
    fn tls_writes_pending(&self) -> bool {
        match self {
            Self::Plain(_) => false,
            Self::Tls(stream) => stream.get_ref().1.wants_write(),
        }
    }
}

impl Connected {
    // Only Pending is eligible. A ready result means EOF, error or unexpected
    // plaintext. The byte may be sensitive and belongs to this client.
    // Pending does not establish liveness beyond this poll.
    fn idle_read_clear(&mut self) -> bool {
        if !coop::has_budget_remaining() {
            return false;
        }
        let mut scratch = Zeroizing::new([0_u8; 1]);
        let mut buffer = ReadBuf::new(scratch.as_mut());
        // The idle socket has no task owner. A noop waker prevents its
        // readiness registration retaining or waking a completed request.
        let mut context = Context::from_waker(Waker::noop());
        let pending = Pin::new(&mut self.socket)
            .poll_read(&mut context, &mut buffer)
            .is_pending();
        // Tokio may return Pending before checking I/O when the cooperative
        // budget is exhausted. That result cannot qualify a parked socket.
        pending && coop::has_budget_remaining() && !self.socket.tls_writes_pending()
    }

    fn same_runtime(&self) -> bool {
        self.runtime.is_some() && self.runtime == current_runtime()
    }
}

fn current_runtime() -> Option<Id> {
    Handle::try_current().ok().map(|handle| handle.id())
}

impl HttpClient {
    pub(super) async fn checkout(
        &self,
        url: &url::Url,
        resolver: Option<&dyn AddressResolver>,
        operation: &'static str,
        deadline: Instant,
    ) -> Result<Connected, Error> {
        let idle = self.idle.lock().take();
        if let Some(mut idle) = idle
            && idle.connection.same_runtime()
            && idle.origin == url.origin()
            && Instant::now().saturating_duration_since(idle.parked_at) < IDLE_ELIGIBILITY
            && idle.connection.idle_read_clear()
        {
            return Ok(idle.connection);
        }
        self.connect(url, resolver, operation, deadline).await
    }

    pub(super) fn park(&self, mut connection: Connected, origin: url::Origin) {
        if connection.same_runtime() && connection.idle_read_clear() {
            let idle = IdleConnection {
                connection,
                origin,
                parked_at: Instant::now(),
            };
            let displaced = self.idle.lock().replace(idle);
            drop(displaced);
        }
    }

    async fn connect(
        &self,
        url: &url::Url,
        resolver: Option<&dyn AddressResolver>,
        operation: &'static str,
        deadline: Instant,
    ) -> Result<Connected, Error> {
        let runtime = current_runtime();
        let failure = |category| Error::Transport {
            operation,
            category,
        };
        let host = url
            .host()
            .ok_or(Error::Configuration(ConfigurationError::InvalidEndpoint))?;
        let tcp = timeout_at(deadline, connect_socket(url, resolver))
            .await
            .map_err(|_| failure(TransportFailure::ConnectionTimeout))?
            .map_err(|error| match error {
                ConnectSocketError::InvalidEndpoint => {
                    Error::Configuration(ConfigurationError::InvalidEndpoint)
                }
                ConnectSocketError::Resolution(reason) => {
                    failure(TransportFailure::ResolutionFailed(reason))
                }
                ConnectSocketError::Io(_) => failure(TransportFailure::ConnectionFailed),
            })?;
        let socket = if url.scheme() == "http" {
            Socket::Plain(tcp)
        } else {
            let name = match host {
                url::Host::Domain(domain) => {
                    rustls::pki_types::ServerName::try_from(domain.to_owned())
                        .map_err(|_| Error::Configuration(ConfigurationError::InvalidEndpoint))?
                }
                url::Host::Ipv4(address) => std::net::IpAddr::V4(address).into(),
                url::Host::Ipv6(address) => std::net::IpAddr::V6(address).into(),
            };
            let tls = timeout_at(deadline, self.tls.connect(name, tcp))
                .await
                .map_err(|_| failure(TransportFailure::ConnectionTimeout))?
                .map_err(|_| failure(TransportFailure::ConnectionFailed))?;
            Socket::Tls(Box::new(tls))
        };
        Ok(Connected {
            socket,
            runtime: runtime.filter(|id| Some(*id) == current_runtime()),
        })
    }
}

pub(super) fn build_http_client(timeout: Duration) -> Result<HttpClient, Error> {
    if Instant::now().checked_add(timeout).is_none() {
        return Err(Error::Configuration(
            ConfigurationError::InvalidRequestTimeout,
        ));
    }
    let roots = webpki_roots::TLS_SERVER_ROOTS
        .iter()
        .cloned()
        .collect::<rustls::RootCertStore>();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Configuration(ConfigurationError::TlsSetup))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols.push(b"http/1.1".to_vec());
    Ok(HttpClient {
        tls: TlsConnector::from(Arc::new(tls)),
        timeout,
        idle: Arc::new(Mutex::new(None)),
    })
}

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buffer),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buffer),
        }
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, bytes),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, bytes),
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write_vectored(cx, bytes),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write_vectored(cx, bytes),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Plain(stream) => stream.is_write_vectored(),
            Self::Tls(stream) => stream.is_write_vectored(),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

/// Observe bytes actually accepted by the transport and the final flush.
/// Hyper's send readiness alone does not prove a request body was transmitted,
/// particularly if a peer replies early. Signed request bodies have known
/// length and Hyper uses unchunked HTTP framing for their `Full<Bytes>` body.
/// Retain only delimiter progress and remaining byte count, never header bytes.
struct WriteEvidence {
    header_end: u8,
    remaining_body: Option<usize>,
    flushed: bool,
    failed: bool,
}

impl WriteEvidence {
    fn new(body_len: usize) -> Self {
        Self {
            header_end: 0,
            remaining_body: Some(body_len),
            flushed: false,
            failed: false,
        }
    }

    fn observe(&mut self, mut bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.flushed = false;
        while self.header_end < 4 {
            let Some((&byte, tail)) = bytes.split_first() else {
                return;
            };
            bytes = tail;
            self.header_end = match (self.header_end, byte) {
                (1 | 3, b'\n') | (2, b'\r') => self.header_end + 1,
                (_, b'\r') => 1,
                _ => 0,
            };
        }
        self.remaining_body = self
            .remaining_body
            .and_then(|remaining| remaining.checked_sub(bytes.len()));
    }

    fn complete(&self) -> bool {
        !self.failed && self.flushed && self.header_end == 4 && self.remaining_body == Some(0)
    }
}

/// One request's I/O wrapper. Only the bare stream can return to the idle
/// slot; its Hyper driver, write evidence and pending callbacks are dropped.
pub(super) struct TrackedConnection {
    connection: Connected,
    write: WriteEvidence,
}

impl TrackedConnection {
    pub(super) fn new(connection: Connected, body_len: usize) -> Self {
        Self {
            connection,
            write: WriteEvidence::new(body_len),
        }
    }

    pub(super) fn into_flushed(self) -> Option<Connected> {
        (self.write.complete() && !self.connection.socket.tls_writes_pending())
            .then_some(self.connection)
    }
}

impl AsyncRead for TrackedConnection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let initial = buffer.filled().len();
        let had_room = buffer.remaining() != 0;
        let result = Pin::new(&mut self.connection.socket).poll_read(cx, buffer);
        if matches!(result, Poll::Ready(Err(_)))
            || (had_room
                && matches!(result, Poll::Ready(Ok(())))
                && buffer.filled().len() == initial)
        {
            self.write.failed = true;
        }
        result
    }
}

impl AsyncWrite for TrackedConnection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.connection.socket).poll_write(cx, bytes);
        match result {
            Poll::Ready(Ok(written)) => self.write.observe(&bytes[..written]),
            Poll::Ready(Err(_)) => self.write.failed = true,
            Poll::Pending => {}
        }
        result
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.connection.socket).poll_write_vectored(cx, bytes);
        match result {
            Poll::Ready(Ok(mut written)) => {
                for slice in bytes {
                    let accepted = written.min(slice.len());
                    self.write.observe(&slice[..accepted]);
                    written -= accepted;
                    if written == 0 {
                        break;
                    }
                }
            }
            Poll::Ready(Err(_)) => self.write.failed = true,
            Poll::Pending => {}
        }
        result
    }

    fn is_write_vectored(&self) -> bool {
        self.connection.socket.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.connection.socket).poll_flush(cx);
        match result {
            Poll::Ready(Ok(())) => self.write.flushed = true,
            Poll::Ready(Err(_)) => self.write.failed = true,
            Poll::Pending => {}
        }
        result
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.write.failed = true;
        Pin::new(&mut self.connection.socket).poll_shutdown(cx)
    }
}

#[cfg(test)]
#[path = "rest_connection_tests.rs"]
mod tests;
