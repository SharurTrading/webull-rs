// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Untrusted provider text kept out of logs and default formatting.

use std::fmt;

use zeroize::Zeroizing;

/// Untrusted text supplied in a provider response, such as an error code,
/// request identifier, or explanation.
///
/// The text is untrusted remote input and may echo request data. Its `Debug`
/// and `Display` implementations are redacted. The backing text is zeroized
/// on drop, and the type is intentionally not `Clone` so reading the message
/// cannot silently duplicate it. Call [`Self::expose_sensitive_text`]
/// explicitly to read it, and never log or persist the returned text
/// automatically.
#[derive(Eq, PartialEq)]
pub struct VenueMessage(Zeroizing<String>);

impl VenueMessage {
    pub(crate) fn new(text: String) -> Self {
        Self(Zeroizing::new(text))
    }

    /// Returns the exact provider text.
    ///
    /// The returned text may contain sensitive or misleading content and is
    /// the caller's responsibility to handle safely.
    #[must_use]
    pub fn expose_sensitive_text(&self) -> &str {
        self.0.as_str()
    }
}

impl PartialEq<str> for VenueMessage {
    fn eq(&self, other: &str) -> bool {
        self.0.as_str() == other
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_is_redacted_while_explicit_exposure_keeps_the_exact_text() {
        let message = VenueMessage::new("sensitive provider detail".to_owned());
        assert_eq!(format!("{message}"), "[REDACTED]");
        assert_eq!(format!("{message:?}"), "VenueMessage([REDACTED])");
        assert_eq!(message.expose_sensitive_text(), "sensitive provider detail");
    }
}
