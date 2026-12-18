// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! AU order-status event subscriptions over gRPC or server-sent events.
//!
//! Both channels use a single application-key subscription owner. See the
//! [AU trade events reference](https://developer.webull.com.au/apis/docs/reference/custom/subscribe-trade-events/).

mod endpoint;
mod error;
mod model;
mod protocol;
mod stream;
mod transport;

pub use endpoint::TradeEventEndpoint;
pub use error::{TradeEventError, TradeEventTerminalKind};
pub use model::{
    EventOrderStatus, TradeEvent, TradeEventChannel, TradeEventDiagnostics, TradeEventFee,
    TradeEventMetadata, TradeEventOrder, TradeEventRecord, TradeEventScene,
};
pub use stream::TradeEventStream;
