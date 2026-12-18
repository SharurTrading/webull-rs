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
pub(crate) const HEADER_APP_KEY: &str = "x-app-key";
pub(crate) const HEADER_TIMESTAMP: &str = "x-timestamp";
pub(crate) const HEADER_SIGNATURE_ALGORITHM: &str = "x-signature-algorithm";
pub(crate) const HEADER_SIGNATURE_VERSION: &str = "x-signature-version";
pub(crate) const HEADER_NONCE: &str = "x-signature-nonce";
pub(crate) const HEADER_HOST: &str = "host";

/// Deterministic signing inputs shared with headers outside the signature.
///
/// `query` must already be in [`canonical_query`] order so transport and
/// signing use one canonicalization of the transmitted query.
pub(crate) struct SigningInputs<'a> {
    pub(crate) host: &'a str,
    pub(crate) path: &'a str,
    pub(crate) query: &'a [(&'a str, Vec<&'a str>)],
    pub(crate) body: Option<&'a [u8]>,
    pub(crate) timestamp: &'a str,
    pub(crate) nonce: &'a str,
}

/// Returns query pairs in the canonical order shared by signing and the
/// transmitted URL: keys in `BTreeMap` order, each key's values sorted, and
/// keys with no values omitted because transport sends no pair for them.
pub(crate) fn canonical_query(query: &BTreeMap<String, Vec<String>>) -> Vec<(&str, Vec<&str>)> {
    query
        .iter()
        .filter(|(_, values)| !values.is_empty())
        .map(|(name, values)| {
            let mut sorted: Vec<&str> = values.iter().map(String::as_str).collect();
            sorted.sort_unstable();
            (name.as_str(), sorted)
        })
        .collect()
}

/// Computes the documented Webull signature and returns it as standard base64.
///
/// Follows the [signature documentation](https://developer.webull.com/apis/docs/authentication/signature):
/// HMAC-SHA256 over the URL-encoded signing string, with the uppercase SHA256
/// body hash. The AU copy of the page currently shows an MD5 body hash and a
/// different result in its worked example while its own algorithm text
/// specifies SHA256; the US page's SHA256 example is the one this function and
/// its test pin.
pub(crate) fn sign(credentials: &Credentials, inputs: &SigningInputs<'_>) -> Result<String, Error> {
    if inputs.path.is_empty() {
        return Err(Error::Signing);
    }

    let parameters = {
        // `inputs.query` already carries the canonical key order and sorted
        // values; merge signing headers into that sorted view without sorting
        // the query again. A signing header that collides with a query name
        // keeps the same combined sorted order.
        let mut parameters: BTreeMap<&str, Vec<&str>> = inputs
            .query
            .iter()
            .map(|(name, values)| (*name, values.clone()))
            .collect();
        for (name, value) in [
            (HEADER_APP_KEY, credentials.app_key()),
            (HEADER_TIMESTAMP, inputs.timestamp),
            (HEADER_SIGNATURE_ALGORITHM, SIGNATURE_ALGORITHM),
            (HEADER_SIGNATURE_VERSION, SIGNATURE_VERSION),
            (HEADER_NONCE, inputs.nonce),
            (HEADER_HOST, inputs.host),
        ] {
            let values = parameters.entry(name).or_default();
            let position = values.partition_point(|existing| *existing < value);
            values.insert(position, value);
        }
        parameters
    };

    let str1 = {
        let mut str1 = String::new();
        for (name, values) in parameters {
            if !str1.is_empty() {
                str1.push('&');
            }
            str1.push_str(name);
            str1.push('=');
            let mut values = values.iter();
            if let Some(first) = values.next() {
                str1.push_str(first);
                for value in values {
                    str1.push('&');
                    str1.push_str(value);
                }
            }
        }
        str1
    };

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

    // The US signature page's worked example (SHA256 body hash, result
    // WmKFp...). The AU copy of the page currently shows an MD5 body hash
    // E296... and result kvlS6... in its worked example, contradicting its own
    // HMAC-SHA256 algorithm text; do not change this fixture to match the
    // inconsistent AU example.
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
        let query = canonical_query(&query);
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
        let first = sign(
            &credentials,
            &SigningInputs {
                host: "api.webull.com.au",
                path: "/openapi/config",
                query: &[],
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
                query: &[],
                body: Some(b""),
                timestamp: "2026-01-01T00:00:00Z",
                nonce: "0123456789abcdef0123456789abcdef",
            },
        )
        .unwrap_or_else(|error| panic!("fixture request must sign: {error}"));
        assert_eq!(first, second);
    }

    fn sign_with_query(credentials: &Credentials, query: &BTreeMap<String, Vec<String>>) -> String {
        let query = canonical_query(query);
        sign(
            credentials,
            &SigningInputs {
                host: "api.webull.com",
                path: "/openapi/config",
                query: &query,
                body: None,
                timestamp: "2026-01-01T00:00:00Z",
                nonce: "0123456789abcdef0123456789abcdef",
            },
        )
        .unwrap_or_else(|error| panic!("fixture request must sign: {error}"))
    }

    #[test]
    fn percent_encoding_leaves_only_unreserved_characters() {
        assert_eq!(
            percent_encode_unreserved("/p?a=1&a=2"),
            "%2Fp%3Fa%3D1%26a%3D2"
        );
        assert_eq!(percent_encode_unreserved("-._~"), "-._~");
    }

    #[test]
    fn duplicate_query_values_are_sorted_before_signing() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let mut ascending = BTreeMap::new();
        ascending.insert("a".to_owned(), vec!["1".to_owned(), "2".to_owned()]);
        let mut descending = BTreeMap::new();
        descending.insert("a".to_owned(), vec!["2".to_owned(), "1".to_owned()]);
        let mut single = BTreeMap::new();
        single.insert("a".to_owned(), vec!["1".to_owned()]);
        let ascending_signature = sign_with_query(&credentials, &ascending);
        assert_eq!(
            ascending_signature,
            sign_with_query(&credentials, &descending),
            "duplicate query values must be sorted before joining"
        );
        assert_ne!(
            ascending_signature,
            sign_with_query(&credentials, &single),
            "every duplicate query value must contribute to the signature"
        );
    }

    // Expected values below were computed independently from the documented
    // algorithm with Python's `hmac`/`hashlib` and RFC 3986 percent-encoding
    // (confirmed with OpenSSL), using the synthetic credentials and the fixed
    // host, path, timestamp, and nonce supplied by `sign_with_query`.
    //
    // In the collision case the canonical query values "aa", "zz" for `host`
    // merge with the signing `host` value "api.webull.com" as:
    //   host=aa&api.webull.com&zz
    // Appending the signing value after the query values instead would produce
    // host=aa&zz&api.webull.com and the different signature asserted against
    // below.
    #[test]
    fn signing_header_collision_merges_query_and_header_values_in_sorted_order() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let mut collision = BTreeMap::new();
        collision.insert("host".to_owned(), vec!["zz".to_owned(), "aa".to_owned()]);
        collision.insert("a".to_owned(), vec!["1".to_owned()]);
        let collision_signature = sign_with_query(&credentials, &collision);
        assert_eq!(
            collision_signature,
            "5KTWgbNy4bm9bQIGwBfAyqy9DEh61XLo6+fsED0BsGw="
        );
        assert_ne!(
            collision_signature, "Ul1demQChQf13QPooHVkQahDVe4Iv+zv3b1LDII10dk=",
            "the signing-header value must be merged in sorted order, not appended"
        );

        let mut non_collision = BTreeMap::new();
        non_collision.insert("b".to_owned(), vec!["2".to_owned(), "1".to_owned()]);
        non_collision.insert("a".to_owned(), vec!["z".to_owned()]);
        assert_eq!(
            sign_with_query(&credentials, &non_collision),
            "Kx2CfT0iF3MtGwWMZe+yKDDiPeverrzOBBf5Vhkqmx4="
        );
    }

    #[test]
    fn canonical_query_sorts_keys_and_values_and_omits_empty_value_vectors() {
        let mut query = BTreeMap::new();
        query.insert("b".to_owned(), vec!["2".to_owned(), "1".to_owned()]);
        query.insert("a".to_owned(), vec!["z".to_owned()]);
        query.insert("unused".to_owned(), Vec::new());
        assert_eq!(
            canonical_query(&query),
            vec![("a", vec!["z"]), ("b", vec!["1", "2"])],
        );
    }

    #[test]
    fn empty_query_value_vectors_are_not_signed() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let mut with_empty_key = BTreeMap::new();
        with_empty_key.insert("unused".to_owned(), Vec::new());
        let without_query = BTreeMap::new();
        assert_eq!(
            sign_with_query(&credentials, &with_empty_key),
            sign_with_query(&credentials, &without_query),
        );
    }
}
