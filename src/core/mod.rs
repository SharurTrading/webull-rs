// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Shared endpoints, time, errors, and untrusted provider text.

mod endpoints;
mod error;
mod rate;
mod resolver;
mod time;
mod venue_message;
pub(crate) mod wire;

pub use endpoints::{Endpoints, Environment, Region};
pub use error::{
    ConfigurationError, CredentialField, DecodeFailure, Error, TransportFailure, ValidationError,
};
pub use rate::{
    DEFAULT_MAX_EXIT_RESERVE, RateLimit, RateLimitConfig, RateLimitExceeded, RateLimitKind,
    RateLimitReason, RateLimiter, RatePermit,
};
pub use resolver::{AddressResolver, ResolveError, ResolveFuture, StaticResolver};
pub(crate) use resolver::{ConnectSocketError, connect_socket};
pub use time::{Clock, SystemClock};
pub use venue_message::VenueMessage;
