// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Token and application-config wire encoding.

use secrecy::SecretString;
use serde::Serialize;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{
    auth::token::model::{AccessToken, ApiConfig, TokenStatus},
    core::{DecodeFailure, Error},
};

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
