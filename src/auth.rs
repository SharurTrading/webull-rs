// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull token models and wire decoding.

use std::fmt;

use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{Error, error::DecodeFailure};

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

/// Request body for token create and check endpoints.
#[derive(Serialize)]
pub(crate) struct TokenRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<&'a str>,
}

pub(crate) fn encode_token_request(existing: Option<&str>) -> Result<Zeroizing<Vec<u8>>, Error> {
    serde_json::to_vec(&TokenRequest { token: existing })
        .map(Zeroizing::new)
        .map_err(|_| Error::Signing)
}

pub(crate) fn decode_config(operation: &'static str, body: &[u8]) -> Result<ApiConfig, Error> {
    let value: Value = serde_json::from_slice(body).map_err(|_| Error::Decode {
        operation,
        failure: DecodeFailure::Json,
    })?;
    let object = value.as_object().ok_or(Error::Decode {
        operation,
        failure: DecodeFailure::InvalidField("token_check_enabled"),
    })?;
    let token_check_enabled = match object.get("token_check_enabled") {
        Some(Value::Bool(enabled)) => *enabled,
        None | Some(Value::Null) => {
            return Err(Error::Decode {
                operation,
                failure: DecodeFailure::MissingField("token_check_enabled"),
            });
        }
        Some(_) => {
            return Err(Error::Decode {
                operation,
                failure: DecodeFailure::InvalidField("token_check_enabled"),
            });
        }
    };
    Ok(ApiConfig {
        token_check_enabled,
    })
}

pub(crate) fn decode_token(operation: &'static str, body: &[u8]) -> Result<AccessToken, Error> {
    let value: Value = serde_json::from_slice(body).map_err(|_| Error::Decode {
        operation,
        failure: DecodeFailure::Json,
    })?;
    let object = value.as_object().ok_or(Error::Decode {
        operation,
        failure: DecodeFailure::InvalidField("token"),
    })?;

    let token = match object.get("token") {
        Some(Value::String(token)) if !token.is_empty() => token,
        None | Some(Value::Null) => {
            return Err(Error::Decode {
                operation,
                failure: DecodeFailure::MissingField("token"),
            });
        }
        Some(_) => {
            return Err(Error::Decode {
                operation,
                failure: DecodeFailure::InvalidField("token"),
            });
        }
    };
    let token = SecretString::from(token.clone());

    let status = match object.get("status") {
        Some(Value::String(status)) => TokenStatus::from_wire(status),
        None | Some(Value::Null) => {
            return Err(Error::Decode {
                operation,
                failure: DecodeFailure::MissingField("status"),
            });
        }
        Some(_) => {
            return Err(Error::Decode {
                operation,
                failure: DecodeFailure::InvalidField("status"),
            });
        }
    };

    let expiry = object
        .get("expires_at")
        .or_else(|| object.get("expires"))
        .ok_or(Error::Decode {
            operation,
            failure: DecodeFailure::MissingField("expires_at"),
        })?;
    let millis = parse_milliseconds(expiry).ok_or(Error::Decode {
        operation,
        failure: DecodeFailure::InvalidField("expires_at"),
    })?;
    let millis = i64::try_from(millis).map_err(|_| Error::Decode {
        operation,
        failure: DecodeFailure::InvalidField("expires_at"),
    })?;
    let expires_at = jiff::Timestamp::from_millisecond(millis).map_err(|_| Error::Decode {
        operation,
        failure: DecodeFailure::InvalidField("expires_at"),
    })?;

    Ok(AccessToken::new(token, expires_at, status))
}

fn parse_milliseconds(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse::<u64>().ok(),
        _ => None,
    }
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

    #[test]
    fn decode_token_accepts_expires_at_and_legacy_expires_fields() {
        let first = decode_token(
            "create_token",
            br#"{"token":"synthetic-token","expires_at":1735689600000,"status":"PENDING"}"#,
        )
        .unwrap_or_else(|error| panic!("fixture token must decode: {error}"));
        let second = decode_token(
            "create_token",
            br#"{"token":"synthetic-token","expires":"1735689600000","status":"NORMAL"}"#,
        )
        .unwrap_or_else(|error| panic!("fixture token must decode: {error}"));
        assert_eq!(first.status(), &TokenStatus::Pending);
        assert_eq!(second.status(), &TokenStatus::Normal);
        assert_eq!(first.expires_at(), second.expires_at());
        assert_eq!(first.expires_at().as_millisecond(), 1_735_689_600_000);
    }

    #[test]
    fn decode_token_refuses_missing_or_malformed_fields() {
        for (body, failure) in [
            (
                br#"{"expires_at":1735689600000,"status":"NORMAL"}"#.as_slice(),
                DecodeFailure::MissingField("token"),
            ),
            (
                br#"{"token":"","expires_at":1735689600000,"status":"NORMAL"}"#.as_slice(),
                DecodeFailure::InvalidField("token"),
            ),
            (
                br#"{"token":"synthetic-token","expires_at":1735689600000}"#.as_slice(),
                DecodeFailure::MissingField("status"),
            ),
            (
                br#"{"token":"synthetic-token","expires_at":"later","status":"NORMAL"}"#.as_slice(),
                DecodeFailure::InvalidField("expires_at"),
            ),
            (
                br#"{"token":"synthetic-token","status":"NORMAL"}"#.as_slice(),
                DecodeFailure::MissingField("expires_at"),
            ),
        ] {
            let error = decode_token("create_token", body)
                .err()
                .unwrap_or_else(|| panic!("malformed token response must fail"));
            assert!(matches!(
                error,
                Error::Decode {
                    operation: "create_token",
                    failure: observed,
                } if observed == failure
            ));
        }
    }

    #[test]
    fn access_token_debug_output_is_redacted() {
        let token = decode_token(
            "create_token",
            br#"{"token":"synthetic-token","expires_at":1735689600000,"status":"NORMAL"}"#,
        )
        .unwrap_or_else(|error| panic!("fixture token must decode: {error}"));
        let debug = format!("{token:?}");
        assert!(!debug.contains("synthetic-token"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn encode_token_request_omits_absent_token_and_uses_compact_json() {
        let empty = encode_token_request(None)
            .unwrap_or_else(|error| panic!("empty token body must encode: {error}"));
        assert_eq!(empty.as_slice(), b"{}");
        let existing = encode_token_request(Some("synthetic-token"))
            .unwrap_or_else(|error| panic!("existing token body must encode: {error}"));
        assert_eq!(existing.as_slice(), br#"{"token":"synthetic-token"}"#);
    }

    #[test]
    fn decode_config_requires_boolean_token_check_field() {
        let config = decode_config("config", br#"{"token_check_enabled":true}"#)
            .unwrap_or_else(|error| panic!("fixture config must decode: {error}"));
        assert!(config.token_check_enabled);
        for body in [
            br#"{"other":true}"#.as_slice(),
            br#"{"token_check_enabled":"true"}"#.as_slice(),
            b"not-json".as_slice(),
        ] {
            assert!(matches!(
                decode_config("config", body),
                Err(Error::Decode {
                    operation: "config",
                    ..
                })
            ));
        }
    }
}
