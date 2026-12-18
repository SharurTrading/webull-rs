// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull request signing, including the documented Hong Kong legacy dialect.

use std::collections::BTreeMap;

use aws_lc_rs::{digest, hmac};
use base64::Engine as _;
use md5::{Digest as _, Md5};
use zeroize::Zeroizing;

use crate::auth::Credentials;
use crate::core::Error;

pub(crate) const SIGNATURE_VERSION: &str = "1.0";
pub(crate) const HEADER_APP_KEY: &str = "x-app-key";
pub(crate) const HEADER_TIMESTAMP: &str = "x-timestamp";
pub(crate) const HEADER_SIGNATURE_ALGORITHM: &str = "x-signature-algorithm";
pub(crate) const HEADER_SIGNATURE_VERSION: &str = "x-signature-version";
pub(crate) const HEADER_NONCE: &str = "x-signature-nonce";
pub(crate) const HEADER_HOST: &str = "host";

/// The Webull request signature and corresponding body digest algorithm.
/// The current official SDK selects HMAC-SHA256 for all regions. Hong Kong's
/// signature reference additionally documents a legacy algorithm that can
/// be selected explicitly for that deployment.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum SignatureAlgorithm {
    /// HMAC-SHA256 with a SHA256 body digest; the default.
    #[default]
    HmacSha256,
    /// HMAC-SHA1 with an MD5 body digest, solely for explicitly configured
    /// Hong Kong legacy compatibility. No automatic fallback uses it.
    HmacSha1Legacy,
}

impl SignatureAlgorithm {
    pub(crate) const fn header(self) -> &'static str {
        match self {
            Self::HmacSha256 => "HMAC-SHA256",
            Self::HmacSha1Legacy => "HMAC-SHA1",
        }
    }

    fn hmac_algorithm(self) -> hmac::Algorithm {
        match self {
            Self::HmacSha256 => hmac::HMAC_SHA256,
            Self::HmacSha1Legacy => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        }
    }
}

/// Deterministic signing inputs shared with headers outside the signature.
///
/// `query` may be in any order: [`sign`] sorts keys and each key's values,
/// drops keys with no values, and merges duplicate key entries before building
/// the signing string, so caller ordering cannot diverge from the canonical
/// query used for transmission. Query names that collide with signing header
/// names are rejected.
pub(crate) struct SigningInputs<'a> {
    pub(crate) algorithm: SignatureAlgorithm,
    pub(crate) host: &'a str,
    pub(crate) path: &'a str,
    pub(crate) query: &'a [(&'a str, Vec<&'a str>)],
    pub(crate) body: Option<&'a [u8]>,
    pub(crate) timestamp: &'a str,
    pub(crate) nonce: &'a str,
}

/// Returns query pairs in the canonical order used for the transmitted URL:
/// keys in `BTreeMap` order, each key's values sorted, and keys with no values
/// omitted because transport sends no pair for them. [`sign`] applies the same
/// normalization internally, so a noncanonical input slice still signs as the
/// canonical one.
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
/// Follows the [AU signature documentation](https://developer.webull.com.au/apis/docs/authentication/signature):
/// HMAC-SHA256 over the URL-encoded signing string, with the uppercase SHA256
/// body hash. The AU page currently shows an MD5 body hash and a different
/// result in its worked example while its own algorithm text specifies SHA256;
/// this function and its test pin the SHA256 algorithm text against the US
/// page's SHA256 worked example. The explicitly selected
/// [Hong Kong legacy dialect](https://developer.webull.hk/apis/docs/authentication/signature.md)
/// instead uses HMAC-SHA1 and the uppercase MD5 of the exact body bytes.
pub(crate) fn sign(
    credentials: &Credentials,
    inputs: &SigningInputs<'_>,
) -> Result<Zeroizing<String>, Error> {
    if inputs.path.is_empty() {
        return Err(Error::Signing);
    }

    let parameters = {
        // Normalize the caller's query here rather than trusting its order:
        // drop empty value vectors (transport sends no pair for them), merge
        // duplicate key entries and sort every key's values.
        let mut parameters: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (name, values) in inputs.query {
            if values.is_empty() {
                continue;
            }
            parameters
                .entry(*name)
                .or_default()
                .extend(values.iter().copied());
        }
        for values in parameters.values_mut() {
            values.sort_unstable();
        }
        for (name, value) in [
            (HEADER_APP_KEY, credentials.app_key()),
            (HEADER_TIMESTAMP, inputs.timestamp),
            (HEADER_SIGNATURE_ALGORITHM, inputs.algorithm.header()),
            (HEADER_SIGNATURE_VERSION, SIGNATURE_VERSION),
            (HEADER_NONCE, inputs.nonce),
            (HEADER_HOST, inputs.host),
        ] {
            // The official Python SDK's `calc_signature` prepends header
            // values to colliding queries:
            // https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/core/auth/composer/default_signature_composer.py
            // No supported route needs this ambiguous combination; reject it
            // before sending rather than inventing a signing order.
            if parameters.keys().any(|key| key.eq_ignore_ascii_case(name)) {
                return Err(Error::Signing);
            }
            parameters.insert(name, vec![value]);
        }
        parameters
    };

    // The canonical string includes the app key. Allocate enough space before
    // writing credentials so growing the string cannot leave stale copies.
    let parameters_len: usize = parameters
        .iter()
        .map(|(name, values)| {
            name.len()
                + 2
                + values.iter().map(|value| value.len()).sum::<usize>()
                + values.len().saturating_sub(1)
        })
        .sum();
    let mut string_to_sign = Zeroizing::new(String::with_capacity(
        inputs.path.len() + parameters_len + if inputs.body.is_some() { 65 } else { 0 },
    ));
    string_to_sign.push_str(inputs.path);
    for (name, values) in parameters {
        string_to_sign.push('&');
        string_to_sign.push_str(name);
        string_to_sign.push('=');
        for (index, value) in values.into_iter().enumerate() {
            if index != 0 {
                string_to_sign.push('&');
            }
            string_to_sign.push_str(value);
        }
    }
    if let Some(body) = inputs.body.filter(|body| !body.is_empty()) {
        string_to_sign.push('&');
        append_body_hash(&mut string_to_sign, body, inputs.algorithm, true);
    }

    finish_signature(credentials, &string_to_sign, inputs.algorithm)
}

/// Signs the event-subscription body using the provider's SDK event protocol.
/// The pathless event composer joins the sorted five signing headers with `=`
/// and appends the lowercase digest of the serialized request bytes for the
/// selected signature algorithm.
/// See the official SDK's `trade/events/signature_composer.py` and
/// `core/sse/signature_composer.py` at commit ff267fa6e30bda1ca10f89bb3014356d1d33f942.
pub(crate) fn sign_event_body(
    credentials: &Credentials,
    body: &[u8],
    timestamp: &str,
    nonce: &str,
    algorithm: SignatureAlgorithm,
) -> Result<Zeroizing<String>, Error> {
    if body.is_empty() {
        return Err(Error::Signing);
    }
    let parameters = BTreeMap::from([
        (HEADER_APP_KEY, credentials.app_key()),
        (HEADER_TIMESTAMP, timestamp),
        (HEADER_SIGNATURE_ALGORITHM, algorithm.header()),
        (HEADER_SIGNATURE_VERSION, SIGNATURE_VERSION),
        (HEADER_NONCE, nonce),
    ]);
    let length = parameters
        .iter()
        .map(|(key, value)| key.len() + value.len() + 2)
        .sum::<usize>()
        + 65;
    let mut canonical = Zeroizing::new(String::with_capacity(length));
    for (index, (key, value)) in parameters.into_iter().enumerate() {
        if index != 0 {
            canonical.push('=');
        }
        canonical.push_str(key);
        canonical.push('=');
        canonical.push_str(value);
    }
    canonical.push('&');
    append_body_hash(&mut canonical, body, algorithm, false);
    finish_signature(credentials, &canonical, algorithm)
}

fn append_body_hash(
    output: &mut String,
    body: &[u8],
    algorithm: SignatureAlgorithm,
    uppercase: bool,
) {
    let hex = if uppercase {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    let mut append = |hash: &[u8]| {
        for byte in hash {
            output.push(char::from(hex[usize::from(byte >> 4)]));
            output.push(char::from(hex[usize::from(byte & 0x0f)]));
        }
    };
    match algorithm {
        SignatureAlgorithm::HmacSha256 => append(digest::digest(&digest::SHA256, body).as_ref()),
        SignatureAlgorithm::HmacSha1Legacy => {
            let hash = Zeroizing::new(Md5::digest(body).0);
            append(hash.as_slice());
        }
    }
}

fn finish_signature(
    credentials: &Credentials,
    canonical: &str,
    algorithm: SignatureAlgorithm,
) -> Result<Zeroizing<String>, Error> {
    let encoded = percent_encode_unreserved(canonical);
    let mut signing_key = Zeroizing::new(String::with_capacity(credentials.app_secret().len() + 1));
    signing_key.push_str(credentials.app_secret());
    signing_key.push('&');
    let key = hmac::Key::new(algorithm.hmac_algorithm(), signing_key.as_bytes());
    let mut output = Zeroizing::new([0_u8; 32]);
    let tag = hmac::sign_to_buffer(&key, encoded.as_bytes(), output.as_mut_slice())
        .map_err(|_| Error::Signing)?;
    Ok(Zeroizing::new(
        base64::engine::general_purpose::STANDARD.encode(tag),
    ))
}

fn push_hex_uppercase(output: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    output.push(char::from(HEX[usize::from(byte >> 4)]));
    output.push(char::from(HEX[usize::from(byte & 0x0f)]));
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn percent_encode_unreserved(value: &str) -> Zeroizing<String> {
    let capacity: usize = value
        .bytes()
        .map(|byte| if is_unreserved(byte) { 1 } else { 3 })
        .sum();
    let mut output = Zeroizing::new(String::with_capacity(capacity));
    for byte in value.as_bytes() {
        if is_unreserved(*byte) {
            output.push(char::from(*byte));
        } else {
            output.push('%');
            push_hex_uppercase(&mut output, *byte);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_hong_kong_legacy_signature_matches_independent_vectors() {
        let credentials = Credentials::new("synthetic-hk-key", "synthetic-hk-secret")
            .unwrap_or_else(|error| panic!("fixture credentials: {error}"));
        let body = br#"{"value":"1.25"}"#;
        let algorithm = SignatureAlgorithm::HmacSha1Legacy;
        let query = [("symbol", vec!["AAPL"])];
        let inputs = SigningInputs {
            algorithm,
            host: "api.webull.hk",
            path: "/trading/orders/preview",
            query: &query,
            body: Some(body),
            timestamp: "2026-01-01T00:00:00Z",
            nonce: "fixture-nonce-hk",
        };
        let rest = sign(&credentials, &inputs)
            .unwrap_or_else(|error| panic!("fixture REST signature: {error}"));
        assert_eq!(rest.as_str(), "kenjjfFzE0KRMXBf3Kllr9VBqKI=");
        let event = sign_event_body(
            &credentials,
            body,
            inputs.timestamp,
            inputs.nonce,
            algorithm,
        )
        .unwrap_or_else(|error| panic!("fixture event signature: {error}"));
        assert_eq!(event.as_str(), "JMlpP902Tz0xjlF99LmoFLEixRA=");
    }

    #[test]
    fn event_body_signature_matches_the_pinned_pathless_composer() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials: {error}"));
        let body =
            br#"{"subscribeType":1,"timestamp":1700000000000,"accounts":["synthetic-account"]}"#;
        let signature = sign_event_body(
            &credentials,
            body,
            "2023-11-14T22:13:20Z",
            "fixture-nonce",
            SignatureAlgorithm::HmacSha256,
        )
        .unwrap_or_else(|error| panic!("fixture signature: {error}"));
        // Independently computed with the SDK's sorted header join, lowercase
        // digest, percent encoding and HMAC-SHA256 rules.
        assert_eq!(
            signature.as_str(),
            "TyBPF7AL5R6AwzLhRtEevXXPV9+shSq4sXOX1pDGL6E="
        );
    }

    // The US signature page's worked example (SHA256 body hash, result
    // WmKFp...). The AU signature page currently shows an MD5 body hash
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
                algorithm: SignatureAlgorithm::HmacSha256,
                host: "api.webull.com",
                path: "/trade/place_order",
                query: &query,
                body: Some(body),
                timestamp: "2022-01-04T03:55:31Z",
                nonce: "48ef5afed43d4d91ae514aaeafbc29ba",
            },
        )
        .unwrap_or_else(|error| panic!("documented example must sign: {error}"));
        assert_eq!(
            signature.as_str(),
            "WmKFpDtQMSUhCYjmgA66EX5dQo+pS4qOwu3Kl0tb6KU="
        );
    }

    #[test]
    fn empty_body_is_omitted_from_signature_string() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let first = sign(
            &credentials,
            &SigningInputs {
                algorithm: SignatureAlgorithm::HmacSha256,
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
                algorithm: SignatureAlgorithm::HmacSha256,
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

    fn sign_with_query(
        credentials: &Credentials,
        query: &BTreeMap<String, Vec<String>>,
    ) -> Zeroizing<String> {
        let query = canonical_query(query);
        sign(
            credentials,
            &SigningInputs {
                algorithm: SignatureAlgorithm::HmacSha256,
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
            percent_encode_unreserved("/p?a=1&a=2").as_str(),
            "%2Fp%3Fa%3D1%26a%3D2"
        );
        assert_eq!(percent_encode_unreserved("-._~").as_str(), "-._~");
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

    #[test]
    fn unsorted_query_inputs_are_normalized_before_signing() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let sorted = [("a", vec!["1", "2"])];
        let unsorted = [("a", vec!["2", "1"])];
        let duplicate_key = [("a", vec!["2"]), ("a", vec!["1"])];
        let with_empty_vector = [("unused", Vec::<&str>::new()), ("a", vec!["2", "1"])];
        let empty_only = [("unused", Vec::<&str>::new())];
        let no_query: [(&str, Vec<&str>); 0] = [];
        let signature = |query: &[(&str, Vec<&str>)]| {
            sign(
                &credentials,
                &SigningInputs {
                    algorithm: SignatureAlgorithm::HmacSha256,
                    host: "api.webull.com",
                    path: "/openapi/config",
                    query,
                    body: None,
                    timestamp: "2026-01-01T00:00:00Z",
                    nonce: "0123456789abcdef0123456789abcdef",
                },
            )
            .unwrap_or_else(|error| panic!("fixture request must sign: {error}"))
        };
        let sorted_signature = signature(&sorted);
        assert_eq!(
            signature(&unsorted),
            sorted_signature,
            "sign must normalize each key's value order"
        );
        assert_eq!(
            signature(&duplicate_key),
            sorted_signature,
            "duplicate query key entries must merge rather than overwrite"
        );
        assert_eq!(
            signature(&with_empty_vector),
            sorted_signature,
            "sign must drop query keys with empty value vectors"
        );
        assert_eq!(
            signature(&empty_only),
            signature(&no_query),
            "an empty query value vector must not contribute a name= pair"
        );
    }

    #[test]
    fn signing_refuses_queries_colliding_with_signing_header_names() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        for name in [
            HEADER_HOST,
            HEADER_APP_KEY,
            HEADER_TIMESTAMP,
            HEADER_SIGNATURE_ALGORITHM,
            HEADER_SIGNATURE_VERSION,
            HEADER_NONCE,
            "Host",
            "X-App-Key",
        ] {
            let query = [(name, vec!["query-value"])];
            let result = sign(
                &credentials,
                &SigningInputs {
                    algorithm: SignatureAlgorithm::HmacSha256,
                    host: "api.webull.com",
                    path: "/openapi/config",
                    query: &query,
                    body: None,
                    timestamp: "2026-01-01T00:00:00Z",
                    nonce: "0123456789abcdef0123456789abcdef",
                },
            );
            assert!(matches!(result, Err(Error::Signing)));
        }

        // An independent RFC 3986/HMAC-SHA256 vector for ordinary queries.
        let mut non_collision = BTreeMap::new();
        non_collision.insert("b".to_owned(), vec!["2".to_owned(), "1".to_owned()]);
        non_collision.insert("a".to_owned(), vec!["z".to_owned()]);
        assert_eq!(
            sign_with_query(&credentials, &non_collision).as_str(),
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
