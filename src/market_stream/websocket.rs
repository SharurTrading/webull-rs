// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Minimal RFC 6455 client framing for binary MQTT over WebSocket. The
//! connection is polled by its owner; there are no background socket tasks.

use std::{collections::VecDeque, sync::Arc};

use aws_lc_rs::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

use super::{buffer, connection::MarketStreamError, endpoint::MarketStreamEndpoint};
use crate::{
    AddressResolver,
    core::{ConnectSocketError, connect_socket},
};

const HANDSHAKE_LIMIT: usize = 65_536;

trait Socket: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Socket for T {}

pub(super) struct Frame {
    pub(super) fin: bool,
    pub(super) opcode: u8,
    pub(super) payload: Zeroizing<Vec<u8>>,
}

pub(super) struct WebSocket {
    socket: Box<dyn Socket>,
    received: Zeroizing<Vec<u8>>,
    cursor: usize,
    outgoing: VecDeque<Zeroizing<Vec<u8>>>,
    offset: usize,
}

impl WebSocket {
    #[cfg(test)]
    pub(super) fn fixture(socket: impl AsyncRead + AsyncWrite + Send + Unpin + 'static) -> Self {
        Self {
            socket: Box::new(socket),
            received: Zeroizing::new(Vec::new()),
            cursor: 0,
            outgoing: VecDeque::new(),
            offset: 0,
        }
    }

    /// Whether a queued frame still needs an initial or partial socket write.
    /// Callers also preserve a flush attempt separately when framing writes
    /// finished but the underlying transport flush is still pending.
    pub(super) fn has_pending_frame(&self) -> bool {
        !self.outgoing.is_empty()
    }

    pub(super) async fn connect(
        endpoint: &MarketStreamEndpoint,
        resolver: Option<&dyn AddressResolver>,
    ) -> Result<Self, MarketStreamError> {
        let url = &endpoint.0;
        let host = match url.host().ok_or(MarketStreamError::InvalidEndpoint)? {
            url::Host::Domain(name) => name.to_owned(),
            url::Host::Ipv4(ip) => ip.to_string(),
            url::Host::Ipv6(ip) => ip.to_string(),
        };
        let port = url
            .port_or_known_default()
            .ok_or(MarketStreamError::InvalidEndpoint)?;
        let tcp = connect_socket(url, resolver)
            .await
            .map_err(|error| match error {
                ConnectSocketError::InvalidEndpoint => MarketStreamError::InvalidEndpoint,
                ConnectSocketError::Resolution(reason) => MarketStreamError::Resolution(reason),
                ConnectSocketError::Io(kind) => MarketStreamError::Io { kind },
            })?;
        if url.scheme() == "ws"
            && !tcp
                .peer_addr()
                .map_err(|error| MarketStreamError::Io { kind: error.kind() })?
                .ip()
                .is_loopback()
        {
            return Err(MarketStreamError::InvalidEndpoint);
        }
        let mut socket: Box<dyn Socket> = if url.scheme() == "wss" {
            let roots = webpki_roots::TLS_SERVER_ROOTS
                .iter()
                .cloned()
                .collect::<rustls::RootCertStore>();
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(|_| MarketStreamError::Tls)?
            .with_root_certificates(roots)
            .with_no_client_auth();
            let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
            let name = rustls::pki_types::ServerName::try_from(host.clone())
                .map_err(|_| MarketStreamError::InvalidEndpoint)?;
            Box::new(
                connector
                    .connect(name, tcp)
                    .await
                    .map_err(|_| MarketStreamError::Tls)?,
            )
        } else {
            Box::new(tcp)
        };
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| MarketStreamError::Entropy)?;
        let key = STANDARD.encode(nonce);
        let mut challenge = key.clone();
        challenge.push_str("258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        // RFC 6455 uses SHA-1 here as a protocol handshake checksum, not a
        // cryptographic authenticity mechanism; WSS TLS authenticates the peer.
        let accept =
            STANDARD.encode(digest(&SHA1_FOR_LEGACY_USE_ONLY, challenge.as_bytes()).as_ref());
        let authority = match url.host() {
            Some(url::Host::Ipv6(ip)) => format!("[{ip}]:{port}"),
            _ => format!("{host}:{port}"),
        };
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: mqtt\r\n\r\n",
            url.path()
        );
        socket
            .write_all(request.as_bytes())
            .await
            .map_err(|error| MarketStreamError::Io { kind: error.kind() })?;
        socket
            .flush()
            .await
            .map_err(|error| MarketStreamError::Io { kind: error.kind() })?;
        let mut received = Zeroizing::new(Vec::new());
        let end = loop {
            if let Some(position) = received.windows(4).position(|window| window == b"\r\n\r\n") {
                let end = position + 4;
                if end > HANDSHAKE_LIMIT {
                    return Err(MarketStreamError::WebSocketHandshake);
                }
                break end;
            }
            if received.len() >= HANDSHAKE_LIMIT {
                return Err(MarketStreamError::WebSocketHandshake);
            }
            read_more(&mut socket, &mut received).await?;
        };
        validate_handshake(&received[..end], &accept)?;
        received.drain(..end);
        Ok(Self {
            socket,
            received,
            cursor: 0,
            outgoing: VecDeque::new(),
            offset: 0,
        })
    }

    /// Enqueues a complete masked frame. The caller keeps any source buffer
    /// until this synchronous operation returns; only masked bytes remain.
    pub(super) fn enqueue(&mut self, opcode: u8, payload: &[u8]) -> Result<(), MarketStreamError> {
        if opcode >= 8 && payload.len() > 125 {
            return Err(MarketStreamError::MalformedWebSocket);
        }
        let allocation = payload
            .len()
            .checked_add(14)
            .ok_or(MarketStreamError::Allocation)?;
        let mut frame = Zeroizing::new(Vec::new());
        frame
            .try_reserve_exact(allocation)
            .map_err(|_| MarketStreamError::Allocation)?;
        frame.push(0x80 | opcode);
        match payload.len() {
            0..=125 => frame.push(
                0x80 | u8::try_from(payload.len()).map_err(|_| MarketStreamError::Allocation)?,
            ),
            126..=65535 => {
                frame.push(0xfe);
                frame.extend_from_slice(
                    &u16::try_from(payload.len())
                        .map_err(|_| MarketStreamError::Allocation)?
                        .to_be_bytes(),
                );
            }
            length => {
                frame.push(0xff);
                frame.extend_from_slice(
                    &u64::try_from(length)
                        .map_err(|_| MarketStreamError::Allocation)?
                        .to_be_bytes(),
                );
            }
        }
        let mut mask = [0_u8; 4];
        getrandom::fill(&mut mask).map_err(|_| MarketStreamError::Entropy)?;
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );
        self.outgoing
            .try_reserve(1)
            .map_err(|_| MarketStreamError::Allocation)?;
        self.outgoing.push_back(frame);
        Ok(())
    }

    /// Uses cancellation-safe single writes and persists the offset before the
    /// next await. Retains incomplete frames when a caller suspends polling.
    pub(super) async fn flush(&mut self) -> Result<(), MarketStreamError> {
        while let Some(frame) = self.outgoing.front() {
            let written = self
                .socket
                .write(&frame[self.offset..])
                .await
                .map_err(|error| MarketStreamError::Io { kind: error.kind() })?;
            if written == 0 {
                return Err(MarketStreamError::TransportLost);
            }
            self.offset += written;
            if self.offset == frame.len() {
                self.outgoing.pop_front();
                self.offset = 0;
            }
        }
        self.socket
            .flush()
            .await
            .map_err(|error| MarketStreamError::Io { kind: error.kind() })
    }

    pub(super) async fn read(&mut self) -> Result<Frame, MarketStreamError> {
        loop {
            if let Some((frame, consumed)) = parse_frame(&self.received[self.cursor..])? {
                self.cursor += consumed;
                return Ok(frame);
            }
            if self.cursor > 0 {
                self.received.drain(..self.cursor);
                self.cursor = 0;
            }
            read_more(&mut self.socket, &mut self.received).await?;
        }
    }
}

async fn read_more(
    socket: &mut Box<dyn Socket>,
    received: &mut Zeroizing<Vec<u8>>,
) -> Result<(), MarketStreamError> {
    let mut chunk = Zeroizing::new([0_u8; 8192]);
    let read = socket
        .read(&mut *chunk)
        .await
        .map_err(|error| MarketStreamError::Io { kind: error.kind() })?;
    if read == 0 {
        return Err(MarketStreamError::TransportLost);
    }
    buffer::append(received, &chunk[..read])
}

fn validate_handshake(bytes: &[u8], expected_accept: &str) -> Result<(), MarketStreamError> {
    let text = std::str::from_utf8(bytes).map_err(|_| MarketStreamError::WebSocketHandshake)?;
    let mut lines = text.split("\r\n");
    let status = lines.next().ok_or(MarketStreamError::WebSocketHandshake)?;
    let mut status = status.split(' ');
    if status.next() != Some("HTTP/1.1") || status.next() != Some("101") {
        return Err(MarketStreamError::WebSocketHandshake);
    }
    let (mut connection, mut upgrade, mut accept, mut protocol) = (false, false, None, None);
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line
            .split_once(':')
            .ok_or(MarketStreamError::WebSocketHandshake)?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("Connection") {
            connection |= value
                .split(',')
                .any(|word| word.trim().eq_ignore_ascii_case("Upgrade"));
        } else if name.eq_ignore_ascii_case("Upgrade") {
            upgrade |= value
                .split(',')
                .any(|word| word.trim().eq_ignore_ascii_case("websocket"));
        } else if name.eq_ignore_ascii_case("Sec-WebSocket-Accept") {
            if accept.replace(value).is_some() {
                return Err(MarketStreamError::WebSocketHandshake);
            }
        } else if name.eq_ignore_ascii_case("Sec-WebSocket-Protocol") {
            if protocol.replace(value).is_some() {
                return Err(MarketStreamError::WebSocketHandshake);
            }
        } else if name.eq_ignore_ascii_case("Sec-WebSocket-Extensions") {
            return Err(MarketStreamError::WebSocketHandshake);
        }
    }
    if connection && upgrade && accept == Some(expected_accept) && protocol == Some("mqtt") {
        Ok(())
    } else {
        Err(MarketStreamError::WebSocketHandshake)
    }
}

fn parse_frame(bytes: &[u8]) -> Result<Option<(Frame, usize)>, MarketStreamError> {
    let Some(header) = bytes.get(..2) else {
        return Ok(None);
    };
    let fin = header[0] & 0x80 != 0;
    let opcode = header[0] & 15;
    if header[0] & 0x70 != 0 || header[1] & 0x80 != 0 || !matches!(opcode, 0 | 2 | 8 | 9 | 10) {
        return Err(MarketStreamError::MalformedWebSocket);
    }
    let short_len = header[1] & 0x7f;
    let (length, start) = match short_len {
        0..=125 => (usize::from(short_len), 2_usize),
        126 => {
            let Some(raw) = bytes.get(2..4) else {
                return Ok(None);
            };
            let len = usize::from(u16::from_be_bytes([raw[0], raw[1]]));
            if len < 126 {
                return Err(MarketStreamError::MalformedWebSocket);
            }
            (len, 4)
        }
        127 => {
            let Some(raw) = bytes.get(2..10) else {
                return Ok(None);
            };
            let raw: [u8; 8] = raw
                .try_into()
                .map_err(|_| MarketStreamError::MalformedWebSocket)?;
            let len = u64::from_be_bytes(raw);
            if !(65536..(1_u64 << 63)).contains(&len) {
                return Err(MarketStreamError::MalformedWebSocket);
            }
            (
                usize::try_from(len).map_err(|_| MarketStreamError::Allocation)?,
                10,
            )
        }
        _ => return Err(MarketStreamError::MalformedWebSocket),
    };
    if opcode >= 8 && (!fin || length > 125 || (opcode == 8 && length == 1)) {
        return Err(MarketStreamError::MalformedWebSocket);
    }
    let end = start
        .checked_add(length)
        .ok_or(MarketStreamError::Allocation)?;
    let Some(payload) = bytes.get(start..end) else {
        return Ok(None);
    };
    let mut owned = Zeroizing::new(Vec::new());
    owned
        .try_reserve_exact(length)
        .map_err(|_| MarketStreamError::Allocation)?;
    owned.extend_from_slice(payload);
    Ok(Some((
        Frame {
            fin,
            opcode,
            payload: owned,
        },
        end,
    )))
}
