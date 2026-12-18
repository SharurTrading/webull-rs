// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Single application-key lease, accepted-prefix event stream and lifecycle.

use parking_lot::Mutex;
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::time::Instant;

use super::{
    endpoint::TradeEventEndpoint,
    error::TradeEventError,
    model::{
        TradeEvent, TradeEventChannel, TradeEventDiagnostics, TradeEventRecord, TradeEventScene,
    },
    protocol::{Decoded, Parser},
    transport::{Chunk, Transport},
};
use crate::{Client, Region, trading_account::AccountId};

struct Pool {
    // A one-way fingerprint avoids retaining app-key text in the process registry.
    key: Vec<u8>,
    state: Mutex<PoolState>,
}
struct PoolState {
    active: bool,
    cooldown: Option<(Instant, Duration)>,
}
impl PoolState {
    fn remaining(&mut self, now: Instant) -> Option<Duration> {
        let remaining = self
            .cooldown
            .map(|(start, duration)| duration.saturating_sub(now.saturating_duration_since(start)));
        if remaining == Some(Duration::ZERO) {
            self.cooldown = None;
            return None;
        }
        remaining
    }
}
static POOLS: OnceLock<Mutex<Vec<Arc<Pool>>>> = OnceLock::new();

struct Lease(Arc<Pool>);
impl Lease {
    fn reserve(app_key: &str) -> Result<Self, TradeEventError> {
        use aws_lc_rs::digest::{SHA256, digest};
        let key = digest(&SHA256, app_key.as_bytes());
        let now = Instant::now();
        let mut pools = POOLS.get_or_init(Mutex::default).lock();
        pools.retain(|pool| {
            let mut state = pool.state.lock();
            state.remaining(now).is_some() || state.active
        });
        let pool = if let Some(pool) = pools.iter().find(|pool| pool.key == key.as_ref()) {
            Arc::clone(pool)
        } else {
            let pool = Arc::new(Pool {
                key: key.as_ref().to_vec(),
                state: Mutex::new(PoolState {
                    active: false,
                    cooldown: None,
                }),
            });
            pools.push(Arc::clone(&pool));
            pool
        };
        {
            let mut state = pool.state.lock();
            if state.active {
                return Err(TradeEventError::AlreadyActive);
            }
            if let Some(retry_after) = state.remaining(now) {
                return Err(TradeEventError::Cooldown { retry_after });
            }
            state.active = true;
        }
        Ok(Self(pool))
    }
    fn cooldown(&self, duration: Duration) {
        let now = Instant::now();
        let mut state = self.0.state.lock();
        let duration = state
            .remaining(now)
            .map_or(duration, |remaining| remaining.max(duration));
        if !duration.is_zero() {
            state.cooldown = Some((now, duration));
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.state.lock().active = false;
    }
}

fn generation() -> Result<String, TradeEventError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| TradeEventError::Entropy)?;
    let mut id = String::with_capacity(32);
    for byte in bytes {
        id.push(char::from(HEX[usize::from(byte >> 4)]));
        id.push(char::from(HEX[usize::from(byte & 15)]));
    }
    Ok(id)
}

/// One caller-owned regional execution-event subscription generation. Both event
/// transports share a process-wide lease for the same app key.
///
/// No background task is spawned. Repeatedly polling `next_event` drives the
/// HTTP/2 connection, protocol controls and records. A positive provider
/// subscription acknowledgement is exposed as an ordered event; HTTP 200
/// alone does not imply that a subscription is accepted. Ordinary event
/// silence never establishes transport failure. A generation never retries,
/// reconnects or automatically replays a subscription. Accepted records and
/// the terminal result are delivered in order before the local lease retires.
///
/// The caller owns its Tokio I/O and time drivers. Dropping this owner closes
/// the local transport; any unread accepted records are explicitly discarded
/// by that caller action.
pub struct TradeEventStream {
    region: Region,
    channel: TradeEventChannel,
    generation: String,
    transport: Option<Transport>,
    lease: Option<Lease>,
    accounts: BTreeSet<AccountId>,
    parser: Parser,
    queue: VecDeque<TradeEventRecord>,
    terminal: Option<TradeEventError>,
    confirmed: bool,
    accepted: u64,
    delivered: u64,
}

impl Client {
    /// Opens the documented regional order event service using the selected gRPC or
    /// SSE channel. Authenticate first. HTTP response success opens the local
    /// generation; the server's positive subscription event must be observed
    /// before a subscription is considered confirmed.
    ///
    /// # Errors
    /// Returns typed local validation, authentication, shared application-key
    /// lease, transport, timeout, and provider response failures.
    pub async fn subscribe_trade_events(
        &self,
        channel: TradeEventChannel,
        accounts: &[AccountId],
    ) -> Result<TradeEventStream, TradeEventError> {
        let endpoint = TradeEventEndpoint::for_rest(self.endpoints())?;
        self.subscribe_trade_events_at(channel, accounts, &endpoint)
            .await
    }

    /// Opens a subscription at an explicit trusted event service origin or
    /// synthetic loopback HTTP/2 fixture. This sends signed request credentials
    /// only after the origin has been validated and the connection is ready.
    ///
    /// # Errors
    /// Returns typed local validation, authentication, shared application-key
    /// lease, transport, timeout, and provider response failures.
    pub async fn subscribe_trade_events_at(
        &self,
        channel: TradeEventChannel,
        accounts: &[AccountId],
        endpoint: &TradeEventEndpoint,
    ) -> Result<TradeEventStream, TradeEventError> {
        let selected = accounts.iter().cloned().collect::<BTreeSet<_>>();
        if selected.is_empty() || selected.len() != accounts.len() {
            return Err(TradeEventError::Accounts);
        }
        let lease = Lease::reserve(self.event_app_key()?)?;
        let generation = generation()?;
        let transport = Transport::open(self, endpoint, channel, accounts, |delay| {
            lease.cooldown(delay);
        })
        .await?;
        Ok(TradeEventStream {
            region: self.endpoints().region().unwrap_or(Region::Au),
            channel,
            generation,
            transport: Some(transport),
            lease: Some(lease),
            accounts: selected,
            parser: Parser::new(channel),
            queue: VecDeque::new(),
            terminal: None,
            confirmed: false,
            accepted: 0,
            delivered: 0,
        })
    }
}

impl TradeEventStream {
    /// The generation identity of this local event feed.
    #[must_use]
    pub fn generation(&self) -> &str {
        &self.generation
    }
    /// The selected transport channel for this generation.
    #[must_use]
    pub const fn channel(&self) -> TradeEventChannel {
        self.channel
    }
    /// Whether a positive subscription acknowledgement has been observed and
    /// the connection is still open locally.
    #[must_use]
    pub const fn is_confirmed(&self) -> bool {
        self.confirmed && self.transport.is_some()
    }
    /// Local accepted queue depth, age and progress.
    #[must_use]
    pub fn diagnostics(&self) -> TradeEventDiagnostics {
        TradeEventDiagnostics {
            queued: self.queue.len(),
            oldest_age: self
                .queue
                .front()
                .map(|record| Instant::now().saturating_duration_since(record.received_at)),
            accepted: self.accepted,
            delivered: self.delivered,
        }
    }

    fn accept(&mut self, decoded: Decoded) -> Result<(), TradeEventError> {
        if let TradeEvent::Order(order) = &decoded.event {
            if !self.accounts.contains(&order.account_id) {
                return Err(TradeEventError::AccountMismatch);
            }
            let order_id_optional = matches!(
                self.region,
                Region::Eu | Region::Jp | Region::Sg | Region::Th
            );
            if !order_id_optional && order.order_id.is_none() {
                return Err(TradeEventError::Malformed {
                    field: "order_id",
                    metadata: Some(Box::new(decoded.metadata)),
                });
            }
            let price_optional =
                order_id_optional || matches!(self.region, Region::Us | Region::Br);
            let fill = matches!(
                order.scene_type,
                TradeEventScene::Filled | TradeEventScene::FinalFilled
            );
            if order.filled_price.is_none() && (!price_optional || fill) {
                return Err(TradeEventError::Malformed {
                    field: "filled_price",
                    metadata: Some(Box::new(decoded.metadata)),
                });
            }
        }
        let sequence = self
            .accepted
            .checked_add(1)
            .ok_or(TradeEventError::SequenceExhausted)?;
        self.queue
            .try_reserve(1)
            .map_err(|_| TradeEventError::Allocation)?;
        if matches!(decoded.event, TradeEvent::SubscriptionAccepted { .. }) {
            if self.confirmed {
                return Err(TradeEventError::Malformed {
                    field: "duplicate subscription acknowledgement",
                    metadata: Some(Box::new(decoded.metadata)),
                });
            }
            self.confirmed = true;
        }
        self.queue.push_back(TradeEventRecord {
            generation: self.generation.clone(),
            channel: self.channel,
            sequence,
            received_at: Instant::now(),
            subscription_confirmed: self.confirmed,
            metadata: decoded.metadata,
            event: decoded.event,
        });
        self.accepted = sequence;
        Ok(())
    }

    fn decode_available(&mut self) -> Result<(), TradeEventError> {
        while let Some(decoded) = self.parser.next()? {
            self.accept(decoded)?;
        }
        Ok(())
    }

    fn retire(&mut self, error: TradeEventError) {
        // Closing the owned H2 driver leaves no detached socket task. The lease
        // is retained until the prefix and explicit failure have drained.
        self.transport = None;
        self.parser = Parser::new(self.channel);
        self.terminal = Some(error);
    }

    fn release_lease_if_finished(&mut self) {
        if self.transport.is_none() && self.queue.is_empty() && self.terminal.is_none() {
            self.lease = None;
        }
    }

    async fn receive(&mut self) {
        let Some(transport) = self.transport.as_mut() else {
            return;
        };
        let Some(lease) = self.lease.as_ref() else {
            self.retire(TradeEventError::TransportInvariant);
            return;
        };
        match transport.next_chunk().await {
            Ok(Chunk::Data {
                bytes,
                flow_failure,
            }) => {
                if let Err(error) = self
                    .parser
                    .push(&bytes)
                    .and_then(|()| self.decode_available())
                {
                    self.retire(error);
                } else if let Some(error) = flow_failure {
                    self.retire(error);
                }
            }
            Ok(Chunk::End(trailers)) => {
                let transport = transport.end_error(self.channel, trailers.as_ref(), |delay| {
                    lease.cooldown(delay);
                });
                let terminal = match self.parser.end() {
                    Ok(()) => transport,
                    Err(framing) => TradeEventError::FramingAtEnd {
                        framing: Box::new(framing),
                        transport: Box::new(transport),
                    },
                };
                self.retire(terminal);
            }
            Err(error) => self.retire(error),
        }
    }

    /// Delivers the next accepted event in source order. A remote stream end,
    /// malformed record or transport loss is returned as a typed terminal
    /// failure after the accepted prefix, never as a successful empty feed.
    /// `Ok(None)` is returned after shutdown or after observing the terminal
    /// failure and draining the generation. Cancelling this future retains
    /// all already accepted events and partially read framing bytes.
    ///
    /// # Errors
    /// Returns terminal provider, protocol, transport and resource failures.
    pub async fn next_event(&mut self) -> Result<Option<TradeEventRecord>, TradeEventError> {
        while self.queue.is_empty() && self.transport.is_some() {
            self.receive().await;
        }
        if let Some(record) = self.queue.pop_front() {
            self.delivered = record.sequence;
            self.release_lease_if_finished();
            return Ok(Some(record));
        }
        if let Some(error) = self.terminal.take() {
            self.release_lease_if_finished();
            return Err(error);
        }
        self.release_lease_if_finished();
        Ok(None)
    }

    /// Cancels the local HTTP/2 subscription and closes its owned socket.
    /// Previously accepted events are still returned by `next_event`; the
    /// application-key lease remains held until they drain. The caller must
    /// establish a new generation explicitly to resume delivery. Closing the
    /// local socket does not constitute a provider acknowledgment of release.
    pub async fn shutdown(&mut self) {
        if let Some(transport) = self.transport.take()
            && let Err(error) = transport.close().await
        {
            self.terminal = Some(error);
        }
        self.parser = Parser::new(self.channel);
        self.release_lease_if_finished();
    }
}
