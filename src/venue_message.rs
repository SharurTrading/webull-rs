// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Untrusted provider text kept out of logs and default formatting.

use std::fmt;

/// A provider-supplied explanation or message.
///
/// The text is untrusted remote input and may echo request data. Its `Debug`
/// and `Display` implementations are redacted. Call
/// [`Self::expose_sensitive_text`] explicitly to read it, and never log or
/// persist the returned text automatically.
#[derive(Clone, Eq, PartialEq)]
pub struct VenueMessage(String);

impl VenueMessage {
    pub(crate) fn new(text: String) -> Self {
        Self(text)
    }

    /// Returns the exact provider text.
    ///
    /// The returned text may contain sensitive or misleading content and is
    /// the caller's responsibility to handle safely.
    #[must_use]
    pub fn expose_sensitive_text(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for VenueMessage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("VenueMessage([REDACTED])")
    }
}

impl fmt::Display for VenueMessage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}
