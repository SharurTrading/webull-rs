// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Access-token lifecycle models.

use std::fmt;

use secrecy::{ExposeSecret, SecretString};

/// Lifecycle state of a Webull access token.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TokenStatus {
    /// Token was created and is awaiting verification in the Webull app.
    Pending,
    /// Token is verified and valid for authenticated requests.
    Normal,
    /// Token does not exist or was unused for 15 consecutive days.
    Invalid,
    /// Verification was not completed within five minutes.
    Expired,
    /// A status value not listed by the provider was received.
    Unknown(String),
}

impl TokenStatus {
    pub(crate) fn from_wire(value: &str) -> Self {
        match value {
            "PENDING" => Self::Pending,
            "NORMAL" => Self::Normal,
            "INVALID" => Self::Invalid,
            "EXPIRED" => Self::Expired,
            other => Self::Unknown(other.to_owned()),
        }
    }

    /// Returns the provider's wire spelling for this status.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Pending => "PENDING",
            Self::Normal => "NORMAL",
            Self::Invalid => "INVALID",
            Self::Expired => "EXPIRED",
            Self::Unknown(value) => value,
        }
    }

    /// Returns whether this status authorizes authenticated requests.
    #[must_use]
    pub fn is_usable(&self) -> bool {
        matches!(self, Self::Normal)
    }
}

impl fmt::Display for TokenStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A Webull access token with its expiry and lifecycle status.
///
/// The token value uses zeroizing storage and is redacted from `Debug`.
/// Access it explicitly through [`Self::expose_sensitive_token`] only to store
/// or hand it to another trusted component; never log it.
#[derive(Clone)]
pub struct AccessToken {
    token: SecretString,
    expires_at: jiff::Timestamp,
    status: TokenStatus,
}

impl AccessToken {
    pub(crate) fn new(
        token: SecretString,
        expires_at: jiff::Timestamp,
        status: TokenStatus,
    ) -> Self {
        Self {
            token,
            expires_at,
            status,
        }
    }

    /// Returns the token's lifecycle status.
    #[must_use]
    pub fn status(&self) -> &TokenStatus {
        &self.status
    }

    /// Returns the token expiry reported by the provider.
    #[must_use]
    pub fn expires_at(&self) -> jiff::Timestamp {
        self.expires_at
    }

    /// Returns whether the token is `NORMAL` and not expired at `now`.
    #[must_use]
    pub fn is_usable_at(&self, now: jiff::Timestamp) -> bool {
        self.status.is_usable() && now < self.expires_at
    }

    /// Returns the token secret for explicit caller-managed secure storage.
    ///
    /// The returned value must never be logged, formatted, or persisted in
    /// plain text. The crate itself never stores it on disk.
    #[must_use]
    pub fn expose_sensitive_token(&self) -> &str {
        self.token.expose_secret()
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AccessToken")
            .field("token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("status", &self.status)
            .finish()
    }
}

/// Result of the client authentication flow.
#[derive(Debug)]
#[non_exhaustive]
pub enum Authentication {
    /// Token checking is disabled for the application; requests are signed only.
    TokenNotRequired,
    /// Token checking is enabled and a usable token is installed on the client.
    Token(AccessToken),
}

impl Authentication {
    /// Returns the usable token when token checking is enabled.
    #[must_use]
    pub fn token(&self) -> Option<&AccessToken> {
        match self {
            Self::TokenNotRequired => None,
            Self::Token(token) => Some(token),
        }
    }
}

/// Application configuration read from `GET /openapi/config`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ApiConfig {
    /// Whether requests require a verified access token for this application.
    pub token_check_enabled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_status_preserves_known_and_unknown_wire_spellings() {
        assert_eq!(TokenStatus::from_wire("PENDING"), TokenStatus::Pending);
        assert_eq!(TokenStatus::from_wire("NORMAL"), TokenStatus::Normal);
        assert_eq!(TokenStatus::from_wire("INVALID"), TokenStatus::Invalid);
        assert_eq!(TokenStatus::from_wire("EXPIRED"), TokenStatus::Expired);
        assert_eq!(
            TokenStatus::from_wire("FUTURE_STATE"),
            TokenStatus::Unknown("FUTURE_STATE".to_owned())
        );
        assert!(TokenStatus::Normal.is_usable());
        assert!(!TokenStatus::Pending.is_usable());
    }
}
