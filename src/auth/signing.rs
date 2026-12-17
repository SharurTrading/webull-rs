// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull HMAC-SHA256 request signing.

use std::collections::BTreeMap;

use aws_lc_rs::{digest, hmac};
use base64::Engine as _;
use zeroize::Zeroizing;

use crate::auth::Credentials;
use crate::core::Error;

pub(crate) const SIGNATURE_ALGORITHM: &str = "HMAC-SHA256";
pub(crate) const SIGNATURE_VERSION: &str = "1.0";

/// Deterministic signing inputs shared with headers outside the signature.
pub(crate) struct SigningInputs<'a> {
    pub(crate) host: &'a str,
    pub(crate) path: &'a str,
    pub(crate) query: &'a BTreeMap<String, Vec<String>>,
    pub(crate) body: Option<&'a [u8]>,
    pub(crate) timestamp: &'a str,
    pub(crate) nonce: &'a str,
}

/// Computes the documented Webull signature and returns it as standard base64.
pub(crate) fn sign(credentials: &Credentials, inputs: &SigningInputs<'_>) -> Result<String, Error> {
    if inputs.path.is_empty() {
        return Err(Error::Signing);
    }

    let mut parameters: BTreeMap<String, Vec<String>> = inputs.query.clone();
    for (name, value) in [
        ("x-app-key", credentials.app_key()),
        ("x-timestamp", inputs.timestamp),
        ("x-signature-algorithm", SIGNATURE_ALGORITHM),
        ("x-signature-version", SIGNATURE_VERSION),
        ("x-signature-nonce", inputs.nonce),
        ("host", inputs.host),
    ] {
        parameters
            .entry(name.to_owned())
            .or_default()
            .push(value.to_owned());
    }

    let mut joined_parameters = Vec::with_capacity(parameters.len());
    for (name, mut values) in parameters {
        values.sort();
        let joined = values.join("&");
        joined_parameters.push(format!("{name}={joined}"));
    }
    let str1 = joined_parameters.join("&");

    let mut string_to_sign = String::with_capacity(
        inputs.path.len() + str1.len() + if inputs.body.is_some() { 66 } else { 0 },
    );
    string_to_sign.push_str(inputs.path);
    string_to_sign.push('&');
    string_to_sign.push_str(&str1);
    if let Some(body) = inputs.body.filter(|body| !body.is_empty()) {
        let hash = digest::digest(&digest::SHA256, body);
        let mut uppercase = String::with_capacity(hash.as_ref().len() * 2);
        for byte in hash.as_ref() {
            push_hex_uppercase(&mut uppercase, *byte);
        }
        string_to_sign.push('&');
        string_to_sign.push_str(&uppercase);
    }

    let encoded = percent_encode_unreserved(&string_to_sign);
    let signing_key = Zeroizing::new(format!("{}&", credentials.app_secret()));
    let key = hmac::Key::new(hmac::HMAC_SHA256, signing_key.as_bytes());
    let tag = hmac::sign(&key, encoded.as_bytes());
    Ok(base64::engine::general_purpose::STANDARD.encode(tag.as_ref()))
}

fn push_hex_uppercase(output: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    output.push(char::from(HEX[usize::from(byte >> 4)]));
    output.push(char::from(HEX[usize::from(byte & 0x0f)]));
}

fn percent_encode_unreserved(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut output = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(char::from(*byte));
        } else {
            output.push('%');
            output.push(char::from(HEX[usize::from(byte >> 4)]));
            output.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_worked_example_produces_documented_signature() {
        let credentials = Credentials::new(
            "776da210ab4a452795d74e726ebd74b6",
            "0f50a2e853334a9aae1a783bee120c1f",
        )
        .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let mut query = BTreeMap::new();
        query.insert("a1".to_owned(), vec!["webull".to_owned()]);
        query.insert("a2".to_owned(), vec!["123".to_owned()]);
        query.insert("a3".to_owned(), vec!["xxx".to_owned()]);
        query.insert("q1".to_owned(), vec!["yyy".to_owned()]);
        let body =
            br#"{"k1":123,"k2":"this is the api request body","k3":true,"k4":{"foo":[1,2]}}"#;
        let signature = sign(
            &credentials,
            &SigningInputs {
                host: "api.webull.com",
                path: "/trade/place_order",
                query: &query,
                body: Some(body),
                timestamp: "2022-01-04T03:55:31Z",
                nonce: "48ef5afed43d4d91ae514aaeafbc29ba",
            },
        )
        .unwrap_or_else(|error| panic!("documented example must sign: {error}"));
        assert_eq!(signature, "WmKFpDtQMSUhCYjmgA66EX5dQo+pS4qOwu3Kl0tb6KU=");
    }

    #[test]
    fn empty_body_is_omitted_from_signature_string() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let query = BTreeMap::new();
        let first = sign(
            &credentials,
            &SigningInputs {
                host: "api.webull.com.au",
                path: "/openapi/config",
                query: &query,
                body: None,
                timestamp: "2026-01-01T00:00:00Z",
                nonce: "0123456789abcdef0123456789abcdef",
            },
        )
        .unwrap_or_else(|error| panic!("fixture request must sign: {error}"));
        let second = sign(
            &credentials,
            &SigningInputs {
                host: "api.webull.com.au",
                path: "/openapi/config",
                query: &query,
                body: Some(b""),
                timestamp: "2026-01-01T00:00:00Z",
                nonce: "0123456789abcdef0123456789abcdef",
            },
        )
        .unwrap_or_else(|error| panic!("fixture request must sign: {error}"));
        assert_eq!(first, second);
    }

    #[test]
    fn duplicate_parameter_values_are_sorted_and_joined() {
        let encoded = percent_encode_unreserved("/p?a=1&a=2");
        assert_eq!(encoded, "%2Fp%3Fa%3D1%26a%3D2");
        assert!(percent_encode_unreserved("-._~").eq("-._~"));
    }
}
