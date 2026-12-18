// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Single-owner market streaming generation and subscription coordination.

use std::{
    collections::{BTreeSet, VecDeque},
    io,
    sync::{Arc, OnceLock},
    time::Duration,
};

use parking_lot::Mutex;
use thiserror::Error;
use tokio::{sync::watch, time::Instant};

use super::{
    control::{ControlProgress, MarketControlOutcome, PendingControl, is_ambiguous},
    endpoint::MarketStreamEndpoint,
    event::MarketStreamEvent,
    mqtt::{self, Packet},
    protobuf,
    subscription::{MarketSubscribe, MarketSubscription, encode_unsubscribe},
    websocket::{Frame, WebSocket},
};
use crate::{Client, Error};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const RETENTION: Duration = Duration::from_secs(60);
const CONNECTION_LIMIT: usize = 5;
const HEX: &[u8; 16] = b"0123456789abcdef";

/// Safe failure categories for live stock market streaming. A stream failure is
/// delivered after previously accepted events; provider loss does not trigger
/// automatic reconnection or re-subscription.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MarketStreamError {
    /// No supported secure streaming endpoint was provided.
    #[error("invalid market stream endpoint")]
    InvalidEndpoint,
    /// Caller-owned hostname resolution failed before connecting.
    #[error("market stream hostname resolution failed: {0}")]
    Resolution(#[source] crate::ResolveError),
    /// A signed HTTP operation or local authentication failed.
    #[error("market stream HTTP or authentication operation failed: {0}")]
    Client(#[source] Box<Error>),
    /// The documented five-connection application-key limit or retention
    /// period prevents opening another stream.
    #[error("market stream connection limit or retention period is active")]
    ConnectionLimit {
        /// Earliest documented retention delay when known. Active connections
        /// have caller-owned lifetimes, so their release time is unknown.
        retry_after: Option<Duration>,
    },
    /// The locally owned connection reservation no longer agrees with its
    /// pool state. No authenticated CONNECT is submitted from this state.
    #[error("market stream connection reservation invariant failed")]
    ConnectionReservationInvariant,
    /// Provider returned a non-success CONNACK code. Future codes remain exact.
    #[error("market stream connection rejected (MQTT code {code})")]
    ConnectionRejected {
        /// Raw numeric provider result.
        code: u8,
        /// Documented retention delay following connection-limit rejection.
        retry_after: Option<Duration>,
    },
    /// Secure random generation failed.
    #[error("secure random generation failed")]
    Entropy,
    /// TLS configuration or authentication failed.
    #[error("market stream TLS failure")]
    Tls,
    /// The server did not negotiate the documented MQTT WebSocket subprotocol.
    #[error("market stream WebSocket handshake failed")]
    WebSocketHandshake,
    /// Invalid WebSocket framing or fragmentation.
    #[error("malformed market stream WebSocket frame")]
    MalformedWebSocket,
    /// Invalid MQTT packet/header or control state.
    #[error("malformed market stream MQTT packet")]
    MalformedMqtt,
    /// Server supplied an unsupported topic.
    #[error("unsupported market stream topic")]
    UnknownTopic,
    /// Required protobuf/JSON field or structure was malformed.
    #[error("malformed market stream data field: {field}")]
    MalformedPayload {
        /// Safe protocol field name, never the value.
        field: &'static str,
    },
    /// Resource allocation failed for a frame, packet, or event queue.
    #[error("market stream allocation failed")]
    Allocation,
    /// Socket operation failed with a safe I/O error category.
    #[error("market stream socket I/O failed ({kind:?})")]
    Io {
        /// I/O error category.
        kind: io::ErrorKind,
    },
    /// The peer closed the WebSocket or underlying transport.
    #[error("market stream transport was lost")]
    TransportLost,
    /// The peer closed the WebSocket and supplied a status code.
    #[error("market stream peer closed the WebSocket ({code})")]
    PeerClosed {
        /// WebSocket close status, when present.
        code: u16,
    },
    /// The peer sent a valid WebSocket Close frame without a status code.
    #[error("market stream peer closed the WebSocket without a status code")]
    PeerClosedWithoutCode,
    /// A locally initiated close handshake did not receive the peer's Close.
    #[error("market stream WebSocket close handshake timed out")]
    CloseTimeout,
    /// The stream connection did not finish before its deadline.
    #[error("market stream connection timed out")]
    ConnectionTimeout,
    /// A required MQTT or WebSocket control write timed out.
    #[error("market stream protocol control write timed out")]
    ControlTimeout,
    /// Queued heartbeat and control write state became inconsistent.
    #[error("market stream control state invariant failed")]
    ControlStateInvariant,
    /// A previously sent MQTT PINGREQ never received PINGRESP within the
    /// client's keepalive policy. Ordinary market-data silence alone is not
    /// considered failure.
    #[error("market stream MQTT heartbeat response timed out")]
    HeartbeatTimeout,
    /// Local record sequence counter overflowed.
    #[error("market stream sequence counter exhausted")]
    SequenceExhausted,
    /// A control operation was interrupted by transport loss. The
    /// original HTTP result remains attributable even after the socket
    /// was lost. The stream's terminal error remains available separately.
    #[error("market stream {operation} interrupted by socket loss")]
    SubscriptionInterrupted {
        /// Operation name.
        operation: &'static str,
        /// Observed HTTP outcome from the original request.
        http_result: Result<(), Box<Error>>,
    },
    /// A previous control has not yet been observed by its caller. No new
    /// request was sent. Retrieve it with [`MarketStream::resolve_control`].
    #[error("market stream control {operation} is still pending observation")]
    ControlPending {
        /// Previous control operation.
        operation: &'static str,
    },
    /// The signed HTTP attempt may have changed the remote subscription.
    /// No subsequent subscription controls may be sent on this generation.
    #[error("market stream control {operation} has an ambiguous HTTP outcome: {source}")]
    ControlAmbiguous {
        /// Original ambiguous control operation.
        operation: &'static str,
        /// Underlying HTTP, transport, or decode evidence.
        #[source]
        source: Box<Error>,
    },
    /// An earlier control was ambiguous. No further controls may be sent on
    /// this generation. Its event prefix is still available for delivery.
    #[error("market stream control {operation} has an uncertain outcome")]
    ControlUncertain {
        /// Original ambiguous control operation.
        operation: &'static str,
    },
    /// A stream generation has already been closed.
    #[error("market stream is closed")]
    Closed,
}

impl From<Error> for MarketStreamError {
    fn from(value: Error) -> Self {
        Self::Client(Box::new(value))
    }
}

/// An accepted record annotated with source-generation and local ingress order.
/// Local sequence is not a venue sequence and cannot prove venue continuity.
#[derive(Debug)]
#[non_exhaustive]
pub struct StreamRecord {
    /// Unique MQTT session/generation identity.
    pub session_id: String,
    /// Local sequence within this connection, starting at one.
    pub sequence: u64,
    /// Time when the complete provider record was decoded and accepted.
    pub received_at: Instant,
    /// MQTT retained-message flag, preserved separately from event kind.
    pub retained: bool,
    /// MQTT duplicate-delivery flag.
    pub duplicate: bool,
    /// MQTT delivery `QoS` level.
    pub qos: u8,
    /// The provider-native event.
    pub event: MarketStreamEvent,
}

/// Instantaneous accepted-queue lag and progress for one market-data stream.
/// Unread bytes still owned by the network are not counted as accepted events.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
#[non_exhaustive]
pub struct MarketStreamDiagnostics {
    /// Records accepted but not delivered.
    pub queued: usize,
    /// Age of the oldest accepted item that has not been delivered.
    pub oldest_age: Option<Duration>,
    /// Number of accepted records in this generation.
    pub accepted: u64,
    /// Number of records delivered to the caller.
    pub delivered: u64,
}

struct Pool {
    origin: String,
    fingerprint: Vec<u8>,
    state: Mutex<PoolState>,
}

struct PoolState {
    active: BTreeSet<String>,
    retired: Vec<Instant>,
    blocked: Option<Instant>,
}

impl PoolState {
    fn expire(&mut self, now: Instant) {
        self.retired
            .retain(|when| now.saturating_duration_since(*when) < RETENTION);
        if self
            .blocked
            .is_some_and(|when| now.saturating_duration_since(when) >= RETENTION)
        {
            self.blocked = None;
        }
    }

    fn retry_after(&self, now: Instant) -> Option<Duration> {
        self.blocked
            .map(|when| RETENTION.saturating_sub(now.saturating_duration_since(when)))
            .or_else(|| {
                self.retired
                    .iter()
                    .map(|when| RETENTION.saturating_sub(now.saturating_duration_since(*when)))
                    .min()
            })
    }
}

static POOLS: OnceLock<Mutex<Vec<Arc<Pool>>>> = OnceLock::new();

struct Lease {
    pool: Arc<Pool>,
    session: String,
    attempted: bool,
}

impl Lease {
    fn reserve(endpoint: &MarketStreamEndpoint, app_key: &str) -> Result<Self, MarketStreamError> {
        use aws_lc_rs::digest::{SHA256, digest};
        let fingerprint = digest(&SHA256, app_key.as_bytes());
        let origin = endpoint.0.origin().ascii_serialization();
        let session = session_id()?;
        let now = Instant::now();
        let mut pools = POOLS.get_or_init(Mutex::default).lock();
        pools.retain(|pool| {
            let mut state = pool.state.lock();
            state.expire(now);
            !state.active.is_empty() || !state.retired.is_empty() || state.blocked.is_some()
        });
        let pool = if let Some(pool) = pools
            .iter()
            .find(|pool| pool.fingerprint == fingerprint.as_ref() && pool.origin == origin)
        {
            Arc::clone(pool)
        } else {
            let pool = Arc::new(Pool {
                origin,
                fingerprint: fingerprint.as_ref().to_vec(),
                state: Mutex::new(PoolState {
                    active: BTreeSet::new(),
                    retired: Vec::with_capacity(CONNECTION_LIMIT),
                    blocked: None,
                }),
            });
            pools.push(Arc::clone(&pool));
            pool
        };
        {
            let mut state = pool.state.lock();
            if state.blocked.is_some()
                || state.active.len() + state.retired.len() >= CONNECTION_LIMIT
                || !state.active.insert(session.clone())
            {
                return Err(MarketStreamError::ConnectionLimit {
                    retry_after: state.retry_after(now),
                });
            }
        }
        Ok(Self {
            pool,
            session,
            attempted: false,
        })
    }

    fn block(&self) {
        self.pool.state.lock().blocked = Some(Instant::now());
    }

    fn commit(&mut self) -> Result<(), MarketStreamError> {
        let mut state = self.pool.state.lock();
        let now = Instant::now();
        state.expire(now);
        if self.attempted
            || !state.active.contains(&self.session)
            || state.active.len() + state.retired.len() > CONNECTION_LIMIT
        {
            return Err(MarketStreamError::ConnectionReservationInvariant);
        }
        // An overlapping connection can observe provider code 105 while this
        // lease owns a slot but is still waiting on the unauthenticated WS
        // handshake. Recheck that shared evidence at the CONNECT boundary.
        if state.blocked.is_some() {
            return Err(MarketStreamError::ConnectionLimit {
                retry_after: state.retry_after(now),
            });
        }
        self.attempted = true;
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.pool.state.lock();
        state.active.remove(&self.session);
        if self.attempted {
            state.retired.push(Instant::now());
        }
    }
}

fn session_id() -> Result<String, MarketStreamError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| MarketStreamError::Entropy)?;
    // UUID v4 spelling used in the reference. No third-party UUID runtime.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut result = String::with_capacity(36);
    for (index, byte) in bytes.iter().copied().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            result.push('-');
        }
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 15)]));
    }
    Ok(result)
}

struct Driver {
    wire: WebSocket,
    control_allowed: watch::Sender<bool>,
    mqtt: mqtt::Decoder,
    fragmented: bool,
    closing: bool,
    peer_close: Option<MarketStreamError>,
    heartbeat: Heartbeat,
    control_deadline: Option<Instant>,
    close_deadline: Option<Instant>,
    qos2_pending: BTreeSet<u16>,
    // Owns the process-wide connection-limit admission for this generation.
    lease: Lease,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Heartbeat {
    Idle {
        send_by: Instant,
        control_queued: bool,
    },
    /// PINGREQ is prepared and queued, and may have been partially written.
    /// No response deadline exists until the owning flush completes.
    PingQueued,
    Awaiting {
        response_by: Instant,
    },
}

impl Driver {
    async fn connect(
        client: &Client,
        endpoint: &MarketStreamEndpoint,
    ) -> Result<Self, MarketStreamError> {
        let authority = client.event_authority()?;
        let key = client.stream_app_key()?;
        let mut lease = Lease::reserve(endpoint, key)?;
        let mut wire = WebSocket::connect(endpoint, client.resolver()).await?;
        // Recheck the same observed authentication generation after the
        // unauthenticated handshake. Renewing authority cannot authorize an
        // earlier generation's delayed CONNECT.
        client.check_event_authority(&authority)?;
        let packet = mqtt::connect(&lease.session, key)?;
        wire.enqueue(2, &packet)?;
        // All local preparation is complete. Recheck authority and commit the
        // lease against the shared pool before the first MQTT write is polled.
        client.check_event_authority(&authority)?;
        lease.commit()?;
        let mut driver = Self {
            wire,
            control_allowed: watch::Sender::new(true),
            mqtt: mqtt::Decoder::new(),
            fragmented: false,
            closing: false,
            peer_close: None,
            heartbeat: Heartbeat::Idle {
                send_by: Instant::now() + HEARTBEAT_INTERVAL,
                control_queued: true,
            },
            control_deadline: None,
            close_deadline: None,
            qos2_pending: BTreeSet::new(),
            lease,
        };
        let packet = driver.next_packet().await?;
        if let Err(error) = mqtt::connack(&packet) {
            if matches!(
                error,
                MarketStreamError::ConnectionRejected { code: 105, .. }
            ) {
                driver.lease.block();
            }
            return Err(error);
        }
        Ok(driver)
    }

    async fn flush(&mut self) -> Result<(), MarketStreamError> {
        if self.control_deadline.is_none() && !self.wire.has_pending_frame() {
            return Ok(());
        }
        let control_deadline = *self
            .control_deadline
            .get_or_insert_with(|| Instant::now() + CONTROL_TIMEOUT);
        let (deadline, timeout) = match self.close_deadline {
            Some(close) if close <= control_deadline => (close, MarketStreamError::CloseTimeout),
            _ => (control_deadline, MarketStreamError::ControlTimeout),
        };
        if Instant::now() >= deadline {
            return Err(timeout);
        }
        // Keep the write-attempt deadline in the driver, so cancelling a
        // partially polled flush neither resets it nor starts a PINGRESP timer.
        tokio::time::timeout_at(deadline, self.wire.flush())
            .await
            .map_err(|_| timeout)??;
        self.control_deadline = None;
        let next = Instant::now() + HEARTBEAT_INTERVAL;
        self.heartbeat = match self.heartbeat {
            Heartbeat::Idle {
                control_queued: true,
                ..
            } => Heartbeat::Idle {
                send_by: next,
                control_queued: false,
            },
            Heartbeat::PingQueued => Heartbeat::Awaiting { response_by: next },
            unchanged => unchanged,
        };
        Ok(())
    }

    fn control(&mut self, packet: &[u8]) -> Result<(), MarketStreamError> {
        self.wire.enqueue(2, packet)?;
        if let Heartbeat::Idle { control_queued, .. } = &mut self.heartbeat {
            *control_queued = true;
        }
        Ok(())
    }

    fn queue_ping(&mut self) -> Result<(), MarketStreamError> {
        self.wire.enqueue(2, &[0xc0, 0])?;
        self.heartbeat = Heartbeat::PingQueued;
        Ok(())
    }

    async fn next_packet(&mut self) -> Result<Packet, MarketStreamError> {
        loop {
            let flushed = self.flush().await;
            if let Some(close) = self.peer_close.take() {
                return Err(close);
            }
            flushed?;
            let deadline = if self.closing {
                *self
                    .close_deadline
                    .get_or_insert_with(|| Instant::now() + CONTROL_TIMEOUT)
            } else {
                match self.heartbeat {
                    Heartbeat::Idle { send_by, .. } if Instant::now() >= send_by => {
                        self.queue_ping()?;
                        continue;
                    }
                    Heartbeat::Idle { send_by, .. } => send_by,
                    Heartbeat::Awaiting { response_by } => response_by,
                    Heartbeat::PingQueued => return Err(MarketStreamError::ControlStateInvariant),
                }
            };
            if let Some(packet) = self.mqtt.next()? {
                return Ok(packet);
            }
            if self.closing && Instant::now() >= deadline {
                return Err(MarketStreamError::CloseTimeout);
            }
            let frame = tokio::select! {
                biased;
                frame = self.wire.read() => frame?,
                () = tokio::time::sleep_until(deadline) => {
                    if self.closing { return Err(MarketStreamError::CloseTimeout); }
                    if matches!(self.heartbeat, Heartbeat::Awaiting { .. }) { return Err(MarketStreamError::HeartbeatTimeout); }
                    continue;
                }
            };
            self.handle_frame(&frame)?;
        }
    }

    fn handle_frame(&mut self, frame: &Frame) -> Result<(), MarketStreamError> {
        match frame.opcode {
            0 if self.fragmented => {
                self.fragmented = !frame.fin;
                self.mqtt.append(&frame.payload)
            }
            2 if !self.fragmented => {
                self.fragmented = !frame.fin;
                self.mqtt.append(&frame.payload)
            }
            9 => self.wire.enqueue(10, &frame.payload),
            10 => Ok(()),
            8 => {
                let close = if frame.payload.len() >= 2 {
                    let code = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
                    if !matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
                        || std::str::from_utf8(&frame.payload[2..]).is_err()
                    {
                        return Err(MarketStreamError::MalformedWebSocket);
                    }
                    MarketStreamError::PeerClosed { code }
                } else {
                    MarketStreamError::PeerClosedWithoutCode
                };
                // Record close evidence before an awaited write: cancellation
                // cannot erase the terminal code or replay the reply.
                self.control_allowed.send_replace(false);
                if !self.closing {
                    self.wire.enqueue(8, &frame.payload)?;
                }
                self.peer_close = Some(close);
                Ok(())
            }
            _ => Err(MarketStreamError::MalformedWebSocket),
        }
    }

    async fn next_record(&mut self, sequence: u64) -> Result<StreamRecord, MarketStreamError> {
        loop {
            let packet = self.next_packet().await?;
            match packet.header {
                0xd0 if packet.body.is_empty()
                    && matches!(self.heartbeat, Heartbeat::Awaiting { .. }) =>
                {
                    self.heartbeat = Heartbeat::Idle {
                        send_by: Instant::now() + HEARTBEAT_INTERVAL,
                        control_queued: false,
                    };
                }
                0x62 => {
                    let id = mqtt::id(&packet)?;
                    // Duplicate PUBREL is acknowledged again per MQTT 3.1.1.
                    self.qos2_pending.remove(&id);
                    if !self.closing {
                        self.control(&mqtt::ack(0x70, id))?;
                    }
                }
                header if header >> 4 == 3 => {
                    let published = mqtt::publish(&packet)?;
                    if published.qos == 2 {
                        let id = published.id.ok_or(MarketStreamError::MalformedMqtt)?;
                        if !self.qos2_pending.insert(id) {
                            if !published.dup {
                                return Err(MarketStreamError::MalformedMqtt);
                            }
                            if !self.closing {
                                self.control(&mqtt::ack(0x50, id))?;
                            }
                            continue;
                        }
                    }
                    let event = protobuf::decode(published.topic, published.payload)?;
                    if !self.closing
                        && let Some(id) = published.id
                    {
                        self.control(&mqtt::ack(if published.qos == 1 { 0x40 } else { 0x50 }, id))?;
                    }
                    return Ok(StreamRecord {
                        session_id: self.lease.session.clone(),
                        sequence,
                        received_at: Instant::now(),
                        retained: published.retained,
                        duplicate: published.dup,
                        qos: published.qos,
                        event,
                    });
                }
                _ => return Err(MarketStreamError::MalformedMqtt),
            }
        }
    }

    fn begin_shutdown(&mut self) -> Result<(), MarketStreamError> {
        if !self.closing && self.peer_close.is_none() {
            self.closing = true;
            self.control_allowed.send_replace(false);
            self.control(&[0xe0, 0])?;
            self.wire.enqueue(8, &1000_u16.to_be_bytes())?;
        }
        Ok(())
    }
}

/// One owned, explicitly generation-tagged market-data socket.
///
/// No task is spawned. The caller must continuously poll `next_event`, which
/// drives MQTT keepalive and WebSocket ping/pong even if no market messages
/// arrive. Subscription operations also drive the socket while awaiting HTTP
/// and queue all accepted inbound records. Each method is exclusive through
/// `&mut self`, and interrupted read/write operations retain partially read or
/// written frames. Dropping the owner closes the socket; no detached task
/// remains. A new connection requires an explicit subscription and obtains a
/// new generation ID. The server does not expose per-record sequence numbers.
///
/// After shutdown or a terminal error, drain accepted records with `next_event`
/// before reconnecting. Do not call this stream from a synchronous context;
/// the client uses a caller-owned Tokio runtime with I/O and time enabled.
pub struct MarketStream {
    client: Client,
    session: String,
    driver: Option<Driver>,
    terminal: Option<MarketStreamError>,
    control_allowed: watch::Sender<bool>,
    pending_control: Option<PendingControl>,
    uncertain_control: Option<&'static str>,
    accepted: u64,
    delivered: u64,
    queue: VecDeque<StreamRecord>,
}

impl Client {
    /// Opens the documented WSS market-data connection for this client's
    /// built-in regional deployment.
    /// Authenticate first. An existing stream is never automatically replaced.
    ///
    /// # Errors
    /// Returns typed authentication, connection admission, TLS, transport,
    /// MQTT rejection, or timeout failures.
    pub async fn connect_market_stream(&self) -> Result<MarketStream, MarketStreamError> {
        let endpoint = MarketStreamEndpoint::for_rest(self.endpoints())?;
        self.connect_market_stream_at(&endpoint).await
    }

    /// Opens a market-data connection at an explicit validated WebSocket
    /// endpoint, including a local synthetic fixture. Supply only a trusted
    /// deployment endpoint; the MQTT CONNECT sends the app key over it.
    ///
    /// # Errors
    /// Returns typed authentication, connection admission, TLS, transport,
    /// MQTT rejection, or timeout failures.
    pub async fn connect_market_stream_at(
        &self,
        endpoint: &MarketStreamEndpoint,
    ) -> Result<MarketStream, MarketStreamError> {
        let driver = tokio::time::timeout(CONNECT_TIMEOUT, Driver::connect(self, endpoint))
            .await
            .map_err(|_| MarketStreamError::ConnectionTimeout)??;
        Ok(MarketStream {
            client: self.clone(),
            session: driver.lease.session.clone(),
            control_allowed: driver.control_allowed.clone(),
            driver: Some(driver),
            terminal: None,
            pending_control: None,
            uncertain_control: None,
            accepted: 0,
            delivered: 0,
            queue: VecDeque::new(),
        })
    }
}

impl MarketStream {
    /// Session/generation identity used on the signed HTTP subscription calls.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session
    }

    /// Returns accepted-queue diagnostics without consuming records.
    #[must_use]
    pub fn diagnostics(&self) -> MarketStreamDiagnostics {
        MarketStreamDiagnostics {
            queued: self.queue.len(),
            oldest_age: self
                .queue
                .front()
                .map(|event| Instant::now().saturating_duration_since(event.received_at)),
            accepted: self.accepted,
            delivered: self.delivered,
        }
    }

    async fn accept_one(
        driver: &mut Driver,
        accepted: &mut u64,
        queue: &mut VecDeque<StreamRecord>,
    ) -> Result<(), MarketStreamError> {
        let sequence = accepted
            .checked_add(1)
            .ok_or(MarketStreamError::SequenceExhausted)?;
        // Reserve before consuming a complete record, preserving the accepted
        // prefix if local resource exhaustion refuses further ingress.
        queue
            .try_reserve(1)
            .map_err(|_| MarketStreamError::Allocation)?;
        let record = driver.next_record(sequence).await?;
        queue.push_back(record);
        *accepted = sequence;
        Ok(())
    }

    fn retire(&mut self, error: MarketStreamError) {
        let normal_close = self.driver.as_ref().is_some_and(|driver| driver.closing)
            && matches!(
                error,
                MarketStreamError::PeerClosed { code: 1000 }
                    | MarketStreamError::PeerClosedWithoutCode
            );
        self.control_allowed.send_replace(false);
        self.driver = None;
        if !normal_close {
            self.terminal = Some(error);
        }
    }

    fn complete_control(&mut self, response: Result<(), Error>) -> Result<(), MarketStreamError> {
        let pending = self
            .pending_control
            .as_mut()
            .ok_or(MarketStreamError::ControlStateInvariant)?;
        if !matches!(pending.progress, ControlProgress::Waiting(_)) {
            return Err(MarketStreamError::ControlStateInvariant);
        }
        let ambiguous = response.as_ref().is_err_and(is_ambiguous);
        if ambiguous {
            self.uncertain_control = Some(pending.operation);
        }
        let outcome = if self
            .driver
            .as_ref()
            .is_some_and(|driver| driver.peer_close.is_none())
        {
            response.map_err(|source| {
                if ambiguous {
                    MarketStreamError::ControlAmbiguous {
                        operation: pending.operation,
                        source: Box::new(source),
                    }
                } else {
                    MarketStreamError::from(source)
                }
            })
        } else {
            Err(MarketStreamError::SubscriptionInterrupted {
                operation: pending.operation,
                http_result: response.map_err(Box::new),
            })
        };
        pending.progress = ControlProgress::Complete(outcome);
        Ok(())
    }

    /// Advances the socket, or a retained HTTP control, without consuming
    /// either accepted data or a control outcome.
    async fn drive_step(&mut self) -> Result<(), MarketStreamError> {
        let pending =
            self.pending_control
                .as_mut()
                .and_then(|control| match &mut control.progress {
                    ControlProgress::Waiting(future) => Some(future),
                    ControlProgress::Complete(_) => None,
                });
        match (self.driver.as_mut(), pending) {
            (Some(driver), Some(future)) => {
                tokio::select! {
                    received = Self::accept_one(driver, &mut self.accepted, &mut self.queue) => received,
                    response = future => self.complete_control(response),
                }
            }
            (Some(driver), None) => {
                if !*self.control_allowed.borrow() {
                    driver.begin_shutdown()?;
                }
                Self::accept_one(driver, &mut self.accepted, &mut self.queue).await
            }
            (None, Some(future)) => {
                let response = future.await;
                self.complete_control(response)
            }
            (None, None) => Err(MarketStreamError::ControlStateInvariant),
        }
    }

    fn control_waiting(&self) -> bool {
        self.pending_control
            .as_ref()
            .is_some_and(|pending| matches!(pending.progress, ControlProgress::Waiting(_)))
    }

    async fn wait_control(&mut self) -> Result<(), MarketStreamError> {
        while self.control_waiting() {
            if let Err(error) = self.drive_step().await {
                if self.driver.is_none() {
                    return Err(error);
                }
                self.retire(error);
            }
        }
        Ok(())
    }

    async fn drive_one(&mut self) -> Result<(), MarketStreamError> {
        let accepted = self.accepted;
        while self.accepted == accepted {
            self.drive_step().await?;
        }
        Ok(())
    }

    /// Returns the next accepted record in source order. Returns `None` only
    /// after a normal close or once the terminal error has been observed and
    /// the accepted queue is exhausted.
    ///
    /// # Errors
    /// Reports malformed records, unknown topics, transport loss, or heartbeat
    /// timeout after draining the accepted prefix. A terminal generation is
    /// never automatically reconnected.
    pub async fn next_event(&mut self) -> Result<Option<StreamRecord>, MarketStreamError> {
        if self.driver.is_some() {
            // With an accepted prefix waiting, poll the driver for ready
            // control traffic and at most one further complete record. A
            // pending socket operation does not delay delivery. Cancelled
            // local polls retain all partial writes and input framing state.
            let progress = if self.queue.is_empty() {
                Some(self.drive_one().await)
            } else {
                tokio::select! {
                    biased;
                    result = self.drive_one() => Some(result),
                    () = std::future::ready(()) => None,
                }
            };
            if let Some(Err(error)) = progress {
                self.retire(error);
            }
        } else if self.control_waiting() {
            // Preserve the late result even after socket loss. While records
            // or terminal evidence can be delivered, polling the HTTP owner
            // must not delay that delivery.
            let progress = if self.queue.is_empty() && self.terminal.is_none() {
                Some(self.drive_step().await)
            } else {
                tokio::select! {
                    biased;
                    result = self.drive_step() => Some(result),
                    () = std::future::ready(()) => None,
                }
            };
            if let Some(Err(error)) = progress {
                return Err(error);
            }
        }
        if let Some(record) = self.queue.pop_front() {
            self.delivered = record.sequence;
            return Ok(Some(record));
        }
        if let Some(error) = self.terminal.take() {
            return Err(error);
        }
        Ok(None)
    }

    /// Subscribes to the selected symbols through the signed v3 REST route.
    /// This call may enqueue incoming records. Dropping the future retains
    /// the original attempt; retrieve its result using [`Self::resolve_control`]
    /// before making another subscription control call.
    ///
    /// # Errors
    /// Returns typed HTTP/admission failures, encoding errors, and an
    /// interrupted outcome if the source socket was lost while waiting.
    pub async fn subscribe(&mut self, request: &MarketSubscribe) -> Result<(), MarketStreamError> {
        crate::market_data::StockDataContract::for_region(self.client.endpoints().region())
            .validate_category(request.category())?;
        let body = request.encode(&self.session)?;
        self.control_http(
            "market_stream_subscribe",
            "/market-data/streaming/subscribe",
            body,
        )
        .await
    }

    /// Cancels the selected data subscriptions on this generation.
    ///
    /// # Errors
    /// Returns typed HTTP/admission, encoding, or interrupted failures.
    pub async fn unsubscribe(
        &mut self,
        selection: &MarketSubscription,
    ) -> Result<(), MarketStreamError> {
        crate::market_data::StockDataContract::for_region(self.client.endpoints().region())
            .validate_category(selection.category())?;
        let body = encode_unsubscribe(&self.session, Some(selection))?;
        self.control_http(
            "market_stream_unsubscribe",
            "/market-data/streaming/unsubscribe",
            body,
        )
        .await
    }

    /// Cancels all data subscriptions for this generation.
    ///
    /// # Errors
    /// Returns typed HTTP/admission, encoding, or interrupted failures.
    pub async fn unsubscribe_all(&mut self) -> Result<(), MarketStreamError> {
        let body = encode_unsubscribe(&self.session, None)?;
        self.control_http(
            "market_stream_unsubscribe_all",
            "/market-data/streaming/unsubscribe",
            body,
        )
        .await
    }

    async fn control_http(
        &mut self,
        operation: &'static str,
        path: &'static str,
        body: zeroize::Zeroizing<Vec<u8>>,
    ) -> Result<(), MarketStreamError> {
        if let Some(pending) = &self.pending_control {
            return Err(MarketStreamError::ControlPending {
                operation: pending.operation,
            });
        }
        if let Some(operation) = self.uncertain_control {
            return Err(MarketStreamError::ControlUncertain { operation });
        }
        if !*self.control_allowed.borrow()
            || self
                .driver
                .as_ref()
                .is_none_or(|driver| driver.closing || driver.peer_close.is_some())
        {
            return Err(MarketStreamError::Closed);
        }
        let client = self.client.clone();
        let allowed = self.control_allowed.subscribe();
        let future = Box::pin(async move {
            client
                .stream_subscriptions_post(operation, path, body, &allowed)
                .await
        });
        self.pending_control = Some(PendingControl {
            operation,
            progress: ControlProgress::Waiting(future),
        });
        self.resolve_control()
            .await?
            .ok_or(MarketStreamError::ControlStateInvariant)?
            .result
    }

    /// Completes and observes the original subscription control after its
    /// caller stopped polling. While it is pending, another control is refused.
    /// Market records encountered while waiting are retained in source order.
    /// Returns `None` when there is no retained control. Interruption during
    /// this call leaves the same attempt and result available for later polls.
    ///
    /// # Errors
    /// Reports an internal control-state invariant failure. The original HTTP
    /// or socket-interruption result is returned in [`MarketControlOutcome`].
    pub async fn resolve_control(
        &mut self,
    ) -> Result<Option<MarketControlOutcome>, MarketStreamError> {
        self.wait_control().await?;
        match self.pending_control.take() {
            None => Ok(None),
            Some(PendingControl {
                operation,
                progress: ControlProgress::Complete(result),
            }) => Ok(Some(MarketControlOutcome {
                session_id: self.session.clone(),
                operation,
                result,
            })),
            Some(unresolved) => {
                self.pending_control = Some(unresolved);
                Err(MarketStreamError::ControlStateInvariant)
            }
        }
    }

    /// Completes any retained control, sends MQTT DISCONNECT and a WebSocket
    /// Close, and waits for the peer's Close within the control timeout.
    /// Already accepted events, including data received before the peer Close,
    /// remain available via `next_event`. A retained control result remains
    /// available via `resolve_control`.
    /// No background task needs joining.
    ///
    /// # Errors
    /// Reports failure to send final protocol controls, failure to receive a
    /// normal peer Close, or an earlier ambiguous subscription control.
    pub async fn shutdown(&mut self) -> Result<(), MarketStreamError> {
        // An already-dispatched request still owns its response. A request
        // that has not passed the transport's dispatch boundary may no longer
        // send solely because shutdown drives its retained future.
        self.control_allowed.send_replace(false);
        self.wait_control().await?;
        if let Some(driver) = self.driver.as_mut() {
            if let Err(error) = driver.begin_shutdown() {
                self.retire(error);
            }
            while self.driver.is_some() {
                if let Err(error) = self.drive_step().await {
                    self.retire(error);
                }
            }
        }
        if let Some(error) = self.terminal.take() {
            return Err(error);
        }
        if let Some(operation) = self.uncertain_control {
            return Err(MarketStreamError::ControlUncertain { operation });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn fixture_driver(socket: tokio::io::DuplexStream) -> Driver {
        let endpoint =
            MarketStreamEndpoint::custom("ws://127.0.0.1:0/mqtt").expect("fixture endpoint");
        let lease = Lease::reserve(&endpoint, "synthetic-fixture-key").expect("fixture lease");
        Driver {
            wire: WebSocket::fixture(socket),
            control_allowed: watch::Sender::new(true),
            mqtt: mqtt::Decoder::new(),
            fragmented: false,
            closing: false,
            peer_close: None,
            heartbeat: Heartbeat::Idle {
                send_by: Instant::now(),
                control_queued: false,
            },
            control_deadline: None,
            close_deadline: None,
            qos2_pending: BTreeSet::new(),
            lease,
        }
    }

    fn assert_ping_frame(frame: [u8; 8]) {
        assert_eq!(&frame[..2], &[0x82, 0x82]);
        assert_eq!([frame[6] ^ frame[2], frame[7] ^ frame[3]], [0xc0, 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn partially_written_ping_starts_response_deadline_only_when_flush_completes() {
        // The one-byte duplex capacity ensures the first poll writes only a
        // portion of the masked PINGREQ frame, then becomes pending.
        let (socket, mut peer) = tokio::io::duplex(1);
        let mut driver = fixture_driver(socket);
        let mut first = Box::pin(driver.next_packet());
        assert!(futures_util::poll!(first.as_mut()).is_pending());
        drop(first);
        assert_eq!(driver.heartbeat, Heartbeat::PingQueued);
        tokio::time::advance(Duration::from_secs(25)).await;

        let mut resumed = Box::pin(driver.next_packet());
        let mut frame = [0_u8; 8];
        tokio::select! {
            read = peer.read_exact(&mut frame) => { read.expect("fixture receives complete ping"); }
            _ = &mut resumed => panic!("heartbeat ended before its ping finished writing"),
        }
        assert_ping_frame(frame);
        assert!(futures_util::poll!(resumed.as_mut()).is_pending());
        // Five seconds would have exhausted the prior erroneous deadline,
        // measured from queueing. The response timeout begins at the flush.
        tokio::time::advance(Duration::from_secs(6)).await;
        assert!(futures_util::poll!(resumed.as_mut()).is_pending());
        tokio::time::advance(Duration::from_secs(24)).await;
        assert!(matches!(
            resumed.await,
            Err(MarketStreamError::HeartbeatTimeout)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn ready_control_and_records_are_serviced_without_reordering_accepted_backlog() {
        let (socket, mut peer) = tokio::io::duplex(1024);
        let driver = fixture_driver(socket);
        let session = driver.lease.session.clone();
        let client = Client::builder(
            crate::Credentials::new("synthetic-key", "synthetic-secret")
                .expect("fixture credentials"),
            crate::Endpoints::custom("http://127.0.0.1:0/").expect("fixture HTTP endpoint"),
        )
        .build()
        .expect("fixture client");
        let queue = (1..=3)
            .map(|sequence| StreamRecord {
                session_id: session.clone(),
                sequence,
                received_at: Instant::now(),
                retained: false,
                duplicate: false,
                qos: 0,
                event: MarketStreamEvent::Echo,
            })
            .collect::<VecDeque<_>>();
        let mut stream = MarketStream {
            client,
            session,
            control_allowed: driver.control_allowed.clone(),
            driver: Some(driver),
            terminal: None,
            pending_control: None,
            uncertain_control: None,
            accepted: 3,
            delivered: 0,
            queue,
        };
        let first = stream
            .next_event()
            .await
            .expect("fixture first record")
            .expect("accepted record");
        assert_eq!(first.sequence, 1);
        assert_eq!(stream.diagnostics().queued, 2);
        let mut frame = [0; 8];
        // The ping must already be available even though two accepted records
        // remain waiting for caller delivery.
        let mut read = Box::pin(peer.read_exact(&mut frame));
        assert!(matches!(
            futures_util::poll!(read.as_mut()),
            std::task::Poll::Ready(Ok(8))
        ));
        drop(read);
        assert_ping_frame(frame);

        // Interleave the response with a new source record. The next poll must
        // handle PINGRESP, enqueue sequence 4, and still deliver old sequence 2.
        peer.write_all(&[0x82, 10, 0xd0, 0, 0x30, 6, 0, 4, b'e', b'c', b'h', b'o'])
            .await
            .expect("fixture sends PINGRESP and MQTT echo");
        let second = stream
            .next_event()
            .await
            .expect("fixture second record")
            .expect("accepted record");
        assert_eq!(second.sequence, 2);
        let diagnostics = stream.diagnostics();
        assert_eq!(diagnostics.accepted, 4);
        assert_eq!(diagnostics.delivered, 2);
        assert_eq!(diagnostics.queued, 2);
        for sequence in [3, 4] {
            let next = stream
                .next_event()
                .await
                .expect("fixture accepted prefix")
                .expect("fixture record");
            assert_eq!(next.sequence, sequence);
            assert!(matches!(next.event, MarketStreamEvent::Echo));
        }
        assert_eq!(stream.diagnostics().queued, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn missing_peer_close_times_out_after_the_local_controls_are_written() {
        let (socket, mut peer) = tokio::io::duplex(1024);
        let mut driver = fixture_driver(socket);
        driver.begin_shutdown().expect("begin fixture shutdown");
        let mut waiting = Box::pin(driver.next_record(1));
        assert!(futures_util::poll!(waiting.as_mut()).is_pending());
        let mut frames = [0; 16];
        peer.read_exact(&mut frames)
            .await
            .expect("local disconnect and Close");
        assert_eq!(frames[0], 0x82);
        assert_eq!([frames[6] ^ frames[2], frames[7] ^ frames[3]], [0xe0, 0]);
        assert_eq!(frames[8], 0x88);
        assert_eq!([frames[14] ^ frames[10], frames[15] ^ frames[11]], [3, 232]);
        tokio::time::advance(
            CONTROL_TIMEOUT
                .checked_sub(Duration::from_secs(1))
                .expect("fixture timeout is at least one second"),
        )
        .await;
        assert!(futures_util::poll!(waiting.as_mut()).is_pending());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(matches!(
            waiting.await,
            Err(MarketStreamError::CloseTimeout)
        ));
    }
}
