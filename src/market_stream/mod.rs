// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Live US stock and ETF data over MQTT 3.1.1 and secure WebSocket in the
//! reviewed regional deployments.
//!
//! See the [AU streaming specification](https://developer.webull.com.au/apis/docs/market-data-api/data-streaming-api/)
//! and the [subscribe](https://developer.webull.com.au/apis/docs/reference/subscribe/)
//! and [unsubscribe](https://developer.webull.com.au/apis/docs/reference/unsubscribe/)
//! references. Market-data permissions remain with the caller. A new stream
//! generation has a new session ID and must subscribe explicitly.

mod buffer;
mod connection;
mod control;
mod endpoint;
mod event;
mod mqtt;
mod protobuf;
mod subscription;
mod websocket;

pub use connection::{MarketStream, MarketStreamDiagnostics, MarketStreamError, StreamRecord};
pub use control::MarketControlOutcome;
pub use endpoint::MarketStreamEndpoint;
pub use event::{
    BookBroker, BookLevel, BookOrder, MarketStreamEvent, MarketStreamNotice, StreamBasic,
    StreamQuote, StreamSnapshot, StreamTick,
};
pub use subscription::{
    MarketSubscribe, MarketSubscription, MarketSubscriptionError, StreamDataType,
};
