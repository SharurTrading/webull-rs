// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Access-token lifecycle models.

use std::fmt;

use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroizing;

use crate::core::DecodeFailure;

/// Unrecognized provider token status, which may contain sensitive data.
///
/// Formatting is redacted and the value is zeroized on drop. Inspect the
/// exact provider spelling only through [`Self::expose_sensitive_text`].
#[derive(Clone, Eq, PartialEq)]
pub struct UnknownTokenStatus(Zeroizing<String>);

impl From<String> for UnknownTokenStatus {
    fn from(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
}

impl UnknownTokenStatus {
    /// Exposes the exact provider status text, which must not be logged.
    #[must_use]
    pub fn expose_sensitive_text(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for UnknownTokenStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

/// Lifecycle state of a Webull access token.
///
/// Status meanings and the five-minute verification / 15-day inactivity
/// windows follow the [token lifecycle documentation](https://developer.webull.com.au/apis/docs/authentication/token).
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TokenStatus {
    /// Token was created and is awaiting verification in the Webull app.
    Pending,
    /// Token is verified and reported active by the provider.
    ///
    /// The provider can still report an expiry in the past; use
    /// [`AccessToken::is_usable_at`] for the complete usability check.
    Normal,
    /// Token does not exist or was unused for 15 consecutive days.
    Invalid,
    /// Verification was not completed within five minutes.
    Expired,
    /// A status value not listed by the provider was received.
    Unknown(UnknownTokenStatus),
}

impl TokenStatus {
    pub(crate) fn from_wire(value: Zeroizing<String>) -> Self {
        match value.as_str() {
            "PENDING" => Self::Pending,
            "NORMAL" => Self::Normal,
            "INVALID" => Self::Invalid,
            "EXPIRED" => Self::Expired,
            _ => Self::Unknown(UnknownTokenStatus(value)),
        }
    }

    /// Returns the provider's wire spelling for this status.
    ///
    /// Unknown spellings are untrusted and may contain sensitive data. Never
    /// log the returned text; use the status's redacted `Display` instead.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Pending => "PENDING",
            Self::Normal => "NORMAL",
            Self::Invalid => "INVALID",
            Self::Expired => "EXPIRED",
            Self::Unknown(value) => value.expose_sensitive_text(),
        }
    }

    /// Returns whether this is the provider's `NORMAL` (active) status.
    ///
    /// This checks the status alone. A `NORMAL` token is usable only before
    /// its provider expiry; use [`AccessToken::is_usable_at`] when the expiry
    /// matters.
    #[must_use]
    pub fn is_normal(&self) -> bool {
        matches!(self, Self::Normal)
    }
}

impl fmt::Display for TokenStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(_) => formatter.write_str("UNKNOWN ([REDACTED])"),
            _ => formatter.write_str(self.as_str()),
        }
    }
}

/// Returns whether a raw access-token value follows the provider's format.
///
/// The [Create Token](https://developer.webull.com.au/apis/docs/reference/create-token/)
/// and [Check Token](https://developer.webull.com.au/apis/docs/reference/check-token/)
/// references specify a token of 32 hexadecimal characters.
pub(crate) fn is_valid_token_value(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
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
    /// Builds a token from its wire parts, enforcing the documented format.
    ///
    /// The token value must contain exactly 32 ASCII hexadecimal characters.
    /// An invalid value returns [`DecodeFailure::InvalidField`].
    pub(crate) fn new(
        token: SecretString,
        expires_at: jiff::Timestamp,
        status: TokenStatus,
    ) -> Result<Self, DecodeFailure> {
        if !is_valid_token_value(token.expose_secret()) {
            return Err(DecodeFailure::InvalidField("token"));
        }
        Ok(Self {
            token,
            expires_at,
            status,
        })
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
        self.status.is_normal() && now < self.expires_at
    }

    /// Returns the token secret for explicit caller-managed secure storage.
    ///
    /// The returned value must never be logged or formatted. A caller that
    /// persists it does so through storage it owns and protects, such as a
    /// restrictive-permission local cache or an OS keychain; the crate itself
    /// never stores it.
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
        assert_eq!(
            TokenStatus::from_wire("PENDING".to_owned().into()),
            TokenStatus::Pending
        );
        assert_eq!(
            TokenStatus::from_wire("NORMAL".to_owned().into()),
            TokenStatus::Normal
        );
        assert_eq!(
            TokenStatus::from_wire("INVALID".to_owned().into()),
            TokenStatus::Invalid
        );
        assert_eq!(
            TokenStatus::from_wire("EXPIRED".to_owned().into()),
            TokenStatus::Expired
        );
        assert_eq!(
            TokenStatus::from_wire("FUTURE_STATE".to_owned().into()),
            TokenStatus::Unknown("FUTURE_STATE".to_owned().into())
        );
        assert!(TokenStatus::Normal.is_normal());
        assert!(!TokenStatus::Pending.is_normal());
    }

    #[test]
    fn token_values_must_be_exactly_32_ascii_hex_characters() {
        assert!(is_valid_token_value("01230123012301230123012301230123"));
        assert!(is_valid_token_value("ABCDABCDABCDABCDABCDABCDABCDABCD"));
        for invalid in [
            "",
            " token",
            "token ",
            "to ken",
            "to\nken",
            "t\u{00f6}ken",
            "0123012301230123012301230123012",
            "012301230123012301230123012301230",
            "0123012301230123012301230123012g",
        ] {
            assert!(
                !is_valid_token_value(invalid),
                "token {invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn access_token_new_enforces_the_sendable_token_value() {
        let expires_at = jiff::Timestamp::from_millisecond(1_735_689_600_000)
            .unwrap_or_else(|error| panic!("fixture expiry must be valid: {error}"));
        let now = jiff::Timestamp::from_millisecond(1_700_000_000_000)
            .unwrap_or_else(|error| panic!("fixture instant must be valid: {error}"));
        let usable = AccessToken::new(
            SecretString::from("01230123012301230123012301230123"),
            expires_at,
            TokenStatus::Normal,
        )
        .unwrap_or_else(|failure| panic!("sendable token must construct: {failure:?}"));
        assert!(usable.is_usable_at(now));
        for invalid in [
            "",
            " token",
            "token ",
            "to ken",
            "to\nken",
            "t\u{00f6}ken",
            "0123012301230123012301230123012",
            "012301230123012301230123012301230",
            "0123012301230123012301230123012g",
        ] {
            let failure =
                AccessToken::new(SecretString::from(invalid), expires_at, TokenStatus::Normal)
                    .err()
                    .unwrap_or_else(|| panic!("unsendable token {invalid:?} must be rejected"));
            assert_eq!(failure, DecodeFailure::InvalidField("token"));
        }
    }
}
