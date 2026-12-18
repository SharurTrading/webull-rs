// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Token and application-config wire encoding.

use std::fmt;

use secrecy::SecretString;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
};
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

/// Encodes the request body for the [Create Token](https://developer.webull.com.au/apis/docs/reference/create-token/)
/// and [Check Token](https://developer.webull.com.au/apis/docs/reference/check-token/)
/// endpoints, leaving the token out when no existing token is supplied.
/// The official [Python SDK create request](https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/core/http/initializer/token/bean/create_token_request.py)
/// uses the same optional token field for reuse, although the create endpoint's
/// reference page omits the request body schema.
pub(crate) fn encode_token_request(
    operation: &'static str,
    existing: Option<&str>,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    // Allocate before encoding so the caller's token cannot be left behind
    // when a buffer grows. Six bytes per input byte covers JSON escapes.
    let capacity = match existing {
        None => 2,
        Some(token) => token
            .len()
            .checked_mul(6)
            .and_then(|len| len.checked_add(12))
            .ok_or(Error::Encode { operation })?,
    };
    let mut body = Zeroizing::new(Vec::with_capacity(capacity));
    serde_json::to_writer(&mut *body, &TokenRequest { token: existing })
        .map_err(|_| Error::Encode { operation })?;
    Ok(body)
}

/// Decodes the config field read by the official [SDK initializer](https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/core/http/initializer/client_initializer.py).
pub(crate) fn decode_config(operation: &'static str, body: &[u8]) -> Result<ApiConfig, Error> {
    let fields = decode_fields(operation, body)?;
    let token_check_enabled = match fields.token_check_enabled {
        Some(WireValue::Boolean(enabled)) => enabled,
        None | Some(WireValue::Null) => {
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

/// Decodes a token create/check response.
///
/// `expires_at` is a Unix timestamp in milliseconds and `status` uses the
/// documented lifecycle values; an unknown status is retained rather than
/// coerced. See the [Create Token](https://developer.webull.com.au/apis/docs/reference/create-token/)
/// and [Check Token](https://developer.webull.com.au/apis/docs/reference/check-token/)
/// references. The official [Python SDK token manager](https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/core/http/initializer/token/token_manager.py)
/// uses the `expires` alias. Both spellings may coexist only with equal values.
pub(crate) fn decode_token(operation: &'static str, body: &[u8]) -> Result<AccessToken, Error> {
    let fields = decode_fields(operation, body)?;
    let decode_error = |failure| Error::Decode { operation, failure };
    let token = required_text(fields.token, "token").map_err(decode_error)?;
    let status =
        TokenStatus::from_wire(required_text(fields.status, "status").map_err(decode_error)?);
    let expires_at = decode_expiry(fields.expires_at, fields.expires).map_err(decode_error)?;

    AccessToken::new(SecretString::from(token.as_str()), expires_at, status).map_err(decode_error)
}

fn required_text(
    value: Option<WireValue>,
    field: &'static str,
) -> Result<Zeroizing<String>, DecodeFailure> {
    match value {
        Some(WireValue::Text(text)) => Ok(text),
        None | Some(WireValue::Null) => Err(DecodeFailure::MissingField(field)),
        Some(_) => Err(DecodeFailure::InvalidField(field)),
    }
}

fn decode_expiry(
    canonical: Option<WireValue>,
    legacy: Option<WireValue>,
) -> Result<jiff::Timestamp, DecodeFailure> {
    let invalid = DecodeFailure::InvalidField("expires_at");
    let millis = match (canonical, legacy) {
        (None, None) => return Err(DecodeFailure::MissingField("expires_at")),
        (Some(value), None) | (None, Some(value)) => parse_milliseconds(&value).ok_or(invalid)?,
        (Some(canonical), Some(legacy)) => {
            let millis = parse_milliseconds(&canonical).ok_or(invalid)?;
            if parse_milliseconds(&legacy) != Some(millis) {
                return Err(invalid);
            }
            millis
        }
    };
    let millis = i64::try_from(millis).map_err(|_| invalid)?;
    jiff::Timestamp::from_millisecond(millis).map_err(|_| invalid)
}

fn parse_milliseconds(value: &WireValue) -> Option<u64> {
    match value {
        WireValue::Unsigned(value) => Some(*value),
        WireValue::Text(text) if text.bytes().all(|byte| byte.is_ascii_digit()) => {
            text.parse::<u64>().ok()
        }
        _ => None,
    }
}

/// Decode only the recognized authority fields. A duplicate recognized field
/// is invalid even if its later value appears valid. Unknown fields can be
/// skipped without building an intermediate JSON tree containing token text.
fn decode_fields(operation: &'static str, body: &[u8]) -> Result<ResponseFields, Error> {
    let mut decoder = serde_json::Deserializer::from_slice(body);
    let fields = decoder
        .deserialize_map(ResponseVisitor)
        .map_err(|error| Error::Decode {
            operation,
            failure: if error.is_data() {
                DecodeFailure::UnexpectedShape
            } else {
                DecodeFailure::Json
            },
        })?;
    decoder.end().map_err(|_| Error::Decode {
        operation,
        failure: DecodeFailure::Json,
    })?;
    Ok(fields)
}

#[derive(Default)]
struct ResponseFields {
    token_check_enabled: Option<WireValue>,
    token: Option<WireValue>,
    status: Option<WireValue>,
    expires_at: Option<WireValue>,
    expires: Option<WireValue>,
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum FieldName {
    TokenCheckEnabled,
    Token,
    Status,
    ExpiresAt,
    Expires,
    #[serde(other)]
    Unknown,
}

struct ResponseVisitor;

impl<'de> Visitor<'de> for ResponseVisitor {
    type Value = ResponseFields;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an authentication response object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut fields = ResponseFields::default();
        while let Some(field) = map.next_key::<FieldName>()? {
            let slot = match field {
                FieldName::TokenCheckEnabled => &mut fields.token_check_enabled,
                FieldName::Token => &mut fields.token,
                FieldName::Status => &mut fields.status,
                FieldName::ExpiresAt => &mut fields.expires_at,
                FieldName::Expires => &mut fields.expires,
                FieldName::Unknown => {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            let value = map.next_value::<WireValue>()?;
            *slot = Some(if slot.is_some() {
                WireValue::Invalid
            } else {
                value
            });
        }
        Ok(fields)
    }
}

// Known fields use zeroizing storage for any text, including unknown token
// statuses or invalid textual values. Unsupported compound values are skipped.
enum WireValue {
    Null,
    Text(Zeroizing<String>),
    Boolean(bool),
    Unsigned(u64),
    Invalid,
}

impl<'de> Deserialize<'de> for WireValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(WireValueVisitor)
    }
}

struct WireValueVisitor;

impl<'de> Visitor<'de> for WireValueVisitor {
    type Value = WireValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireValue::Null)
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(WireValue::Text(Zeroizing::new(value.to_owned())))
    }

    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(WireValue::Text(Zeroizing::new(value)))
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(WireValue::Boolean(value))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(WireValue::Unsigned(value))
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(u64::try_from(value).map_or(WireValue::Invalid, WireValue::Unsigned))
    }

    fn visit_f64<E: serde::de::Error>(self, _value: f64) -> Result<Self::Value, E> {
        Ok(WireValue::Invalid)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(WireValue::Invalid)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(WireValue::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_token_accepts_expires_at_and_legacy_expires_fields() {
        let first = decode_token(
            "create_token",
            br#"{"token":"01230123012301230123012301230123","expires_at":1735689600000,"status":"PENDING"}"#,
        )
        .unwrap_or_else(|error| panic!("fixture token must decode: {error}"));
        let second = decode_token(
            "create_token",
            br#"{"token":"01230123012301230123012301230123","expires":"1735689600000","status":"NORMAL"}"#,
        )
        .unwrap_or_else(|error| panic!("fixture token must decode: {error}"));
        assert_eq!(first.status(), &TokenStatus::Pending);
        assert_eq!(second.status(), &TokenStatus::Normal);
        assert_eq!(first.expires_at(), second.expires_at());
        assert_eq!(first.expires_at().as_millisecond(), 1_735_689_600_000);
    }

    #[test]
    fn decode_token_preserves_an_unknown_status_as_unusable() {
        let token = decode_token(
            "create_token",
            br#"{"token":"01230123012301230123012301230123","expires_at":1735689600000,"status":"FUTURE_STATE"}"#,
        )
        .unwrap_or_else(|error| panic!("unknown status must remain a decoded status: {error}"));
        assert_eq!(
            token.status(),
            &TokenStatus::Unknown("FUTURE_STATE".to_owned().into())
        );
        let before_expiry = jiff::Timestamp::from_second(1_700_000_000)
            .unwrap_or_else(|error| panic!("fixture instant must be valid: {error}"));
        assert!(!token.is_usable_at(before_expiry));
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
                br#"{"token":"01230123012301230123012301230123","expires_at":1735689600000}"#.as_slice(),
                DecodeFailure::MissingField("status"),
            ),
            (
                br#"{"token":"01230123012301230123012301230123","expires_at":"later","status":"NORMAL"}"#.as_slice(),
                DecodeFailure::InvalidField("expires_at"),
            ),
            (
                br#"{"token":"01230123012301230123012301230123","status":"NORMAL"}"#.as_slice(),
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
    fn non_object_json_bodies_are_reported_as_unexpected_shape() {
        for body in [b"[]".as_slice(), b"\"text\"".as_slice(), b"null".as_slice()] {
            let token_error = decode_token("create_token", body)
                .err()
                .unwrap_or_else(|| panic!("non-object token body must fail"));
            assert!(matches!(
                token_error,
                Error::Decode {
                    operation: "create_token",
                    failure: DecodeFailure::UnexpectedShape,
                }
            ));
            let config_error = decode_config("config", body)
                .err()
                .unwrap_or_else(|| panic!("non-object config body must fail"));
            assert!(matches!(
                config_error,
                Error::Decode {
                    operation: "config",
                    failure: DecodeFailure::UnexpectedShape,
                }
            ));
        }
    }

    #[test]
    fn decode_token_rejects_invalid_token_values() {
        for token in [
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
            let body = serde_json::to_vec(&serde_json::json!({
                "token": token,
                "expires_at": 1_735_689_600_000_u64,
                "status": "NORMAL",
            }))
            .unwrap_or_else(|error| panic!("fixture body must encode: {error}"));
            let error = decode_token("create_token", &body)
                .err()
                .unwrap_or_else(|| panic!("token {token:?} must be rejected"));
            assert!(matches!(
                error,
                Error::Decode {
                    operation: "create_token",
                    failure: DecodeFailure::InvalidField("token"),
                }
            ));
        }
    }

    #[test]
    fn access_token_debug_output_is_redacted() {
        let token = decode_token(
            "create_token",
            br#"{"token":"01230123012301230123012301230123","expires_at":1735689600000,"status":"NORMAL"}"#,
        )
        .unwrap_or_else(|error| panic!("fixture token must decode: {error}"));
        let debug = format!("{token:?}");
        assert!(!debug.contains("01230123012301230123012301230123"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn encode_token_request_omits_absent_token_and_uses_compact_json() {
        let empty = encode_token_request("create_token", None)
            .unwrap_or_else(|error| panic!("empty token body must encode: {error}"));
        assert_eq!(empty.as_slice(), b"{}");
        let existing =
            encode_token_request("create_token", Some("01230123012301230123012301230123"))
                .unwrap_or_else(|error| panic!("existing token body must encode: {error}"));
        assert_eq!(
            existing.as_slice(),
            br#"{"token":"01230123012301230123012301230123"}"#
        );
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

    #[test]
    fn duplicate_authority_fields_fail_instead_of_silently_overwriting() {
        for (body, field) in [
            (
                br#"{"token":"34563456345634563456345634563456","token":"45674567456745674567456745674567","expires_at":1735689600000,"status":"NORMAL"}"#.as_slice(),
                "token",
            ),
            (
                br#"{"token":"01230123012301230123012301230123","expires_at":1735689600000,"status":"INVALID","status":"NORMAL"}"#.as_slice(),
                "status",
            ),
            (
                br#"{"token":"01230123012301230123012301230123","expires_at":1,"expires_at":1735689600000,"status":"NORMAL"}"#.as_slice(),
                "expires_at",
            ),
            (
                br#"{"token":"01230123012301230123012301230123","expires":1,"expires":1735689600000,"status":"NORMAL"}"#.as_slice(),
                "expires_at",
            ),
            (
                br#"{"token":"01230123012301230123012301230123","expires_at":1735689600000,"expires":1,"status":"NORMAL"}"#.as_slice(),
                "expires_at",
            ),
        ] {
            assert!(matches!(
                decode_token("create_token", body),
                Err(Error::Decode {
                    failure: DecodeFailure::InvalidField(observed),
                    ..
                }) if observed == field
            ));
        }
        assert!(matches!(
            decode_config(
                "config",
                br#"{"token_check_enabled":true,"token_check_enabled":false}"#
            ),
            Err(Error::Decode {
                failure: DecodeFailure::InvalidField("token_check_enabled"),
                ..
            })
        ));
    }

    #[test]
    fn unknown_token_status_retains_exact_value_without_echoing_it() {
        let token = decode_token(
            "check_token",
            br#"{"token":"01230123012301230123012301230123","expires":1735689600000,"status":"01230123012301230123012301230123"}"#,
        )
        .unwrap_or_else(|error| panic!("unknown status must decode safely: {error}"));
        assert_eq!(token.status().as_str(), "01230123012301230123012301230123");
        assert!(!format!("{token:?}").contains("01230123012301230123012301230123"));
        assert!(!format!("{}", token.status()).contains("01230123012301230123012301230123"));
        let error = Error::TokenNotUsable {
            status: token.status().clone(),
        };
        assert!(!format!("{error}").contains("01230123012301230123012301230123"));
        assert!(!format!("{error:?}").contains("01230123012301230123012301230123"));
    }
}
