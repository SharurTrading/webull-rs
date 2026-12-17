// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Time sources for request signing and token metadata.

/// Wall-clock source used for signed request timestamps.
///
/// Implementations are injected through [`crate::ClientBuilder::clock`] so
/// tests can produce deterministic signatures without ambient time.
pub trait Clock: Send + Sync {
    /// Returns the current UTC instant.
    fn now(&self) -> jiff::Timestamp;
}

/// System wall clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> jiff::Timestamp {
        jiff::Timestamp::now()
    }
}
