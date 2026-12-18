// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Signed request transport and bounded HTTP responses.

use std::{collections::BTreeMap, fmt, sync::Arc, time::Duration};

use bytes::Bytes;
use futures_util::StreamExt as _;
use reqwest::{
    Method,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use zeroize::Zeroizing;

use crate::{
    auth::{
        AccessToken, Credentials, HEADER_APP_KEY, HEADER_HOST, HEADER_NONCE,
        HEADER_SIGNATURE_ALGORITHM, HEADER_SIGNATURE_VERSION, HEADER_TIMESTAMP,
        SIGNATURE_ALGORITHM, SIGNATURE_VERSION, SigningInputs, canonical_query, sign,
    },
    core::{
        Clock, ConfigurationError, Endpoints, Error, RateLimitExceeded, RateLimitKind, RateLimiter,
        RatePermit, TransportFailure, ValidationError, VenueMessage,
    },
};

const HEADER_SIGNATURE: &str = "x-signature";
const HEADER_VERSION: &str = "x-version";
const HEADER_ACCESS_TOKEN: &str = "x-access-token";
const HEADER_REQUEST_ID: &str = "x-request-id";
const USER_AGENT: &str = concat!("webull-client/", env!("CARGO_PKG_VERSION"));

/// Rate-admission class for a signed request.
///
/// Config and token requests are ordinary. Exit-class admission is reserved
/// for order-mutation, cancel, and close routes when the trading API is added;
/// it uses the full order-mutation limit including the reserve.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AdmissionClass {
    /// Ordinary admission for the named category.
    Ordinary(RateLimitKind),
    /// Exit-class order-mutation admission using the reserve-protected
    /// capacity. The category is implied and is always order mutation.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "exit-class order-mutation routes arrive with the trading API; the narrow internal admission test exercises this branch"
        )
    )]
    Exit,
}

pub(super) struct SignedRequest<'a> {
    pub(super) operation: &'static str,
    /// Admission class; config and token requests stay ordinary.
    pub(super) admission: AdmissionClass,
    pub(super) method: Method,
    pub(super) path: &'static str,
    pub(super) version: &'static str,
    pub(super) query: &'a BTreeMap<String, Vec<String>>,
    /// Request body bytes. Token create/check bodies are encoded into
    /// zeroizing storage and handed to the HTTP client without a further copy.
    pub(super) body: Option<Zeroizing<Vec<u8>>>,
}

pub(super) struct TransportContext<'a> {
    pub(super) credentials: &'a Credentials,
    pub(super) endpoints: &'a Endpoints,
    pub(super) http: &'a reqwest::Client,
    pub(super) response_limit: usize,
    pub(super) rate_limiter: &'a RateLimiter,
    pub(super) clock: &'a dyn Clock,
    pub(super) nonce_source: &'a (dyn Fn() -> Result<String, Error> + Send + Sync),
    pub(super) access_token: Option<&'a AccessToken>,
    pub(super) auth_superseded: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
}

/// Complete HTTP success response, retaining transport evidence until the
/// product-specific parser has accepted the body.
pub(super) struct SignedResponse {
    operation: &'static str,
    status: u16,
    request_id: Option<VenueMessage>,
    retry_after: Option<Duration>,
    body: Zeroizing<Vec<u8>>,
}

impl SignedResponse {
    pub(super) fn decode<T>(
        self,
        decoder: impl FnOnce(&'static str, &[u8]) -> Result<T, Error>,
    ) -> Result<T, Error> {
        decoder(self.operation, &self.body).map_err(|source| Error::HttpDecode {
            operation: self.operation,
            status: self.status,
            request_id: self.request_id,
            retry_after: self.retry_after,
            source: Box::new(source),
        })
    }
}

pub(super) fn rate_limit_error(operation: &'static str, refused: RateLimitExceeded) -> Error {
    Error::RateLimitExceeded {
        operation,
        kind: refused.kind,
        reason: refused.reason,
        retry_after: refused.retry_after,
    }
}

fn append_query_pairs(url: &mut url::Url, query: &[(&str, Vec<&str>)]) {
    let mut pairs = url.query_pairs_mut();
    for (name, values) in query {
        for value in values {
            pairs.append_pair(name, value);
        }
    }
}

pub(super) async fn execute_signed(
    context: &TransportContext<'_>,
    mut request: SignedRequest<'_>,
    permit: RatePermit,
) -> Result<SignedResponse, Error> {
    let mut url = context.endpoints.url(request.path)?;
    let canonical = canonical_query(request.query);
    // Keep the base URL treatment: a non-empty query map marks the query even
    // when every value vector is empty, while an empty map leaves the URL bare.
    if !request.query.is_empty() {
        append_query_pairs(&mut url, &canonical);
    }

    let host = host_header_value(&url)?;
    let timestamp_text = format_timestamp(context.clock.now())?;
    let nonce = (context.nonce_source)()?;
    if nonce.is_empty() || nonce.bytes().any(|byte| !(0x21..=0x7e).contains(&byte)) {
        return Err(Error::Validation(ValidationError::Nonce));
    }
    let signature = sign(
        context.credentials,
        &SigningInputs {
            host: &host,
            path: url.path(),
            query: &canonical,
            body: request.body.as_ref().map(|body| body.as_slice()),
            timestamp: &timestamp_text,
            nonce: &nonce,
        },
    )?;
    let headers = request_headers(
        context,
        &HeaderInput {
            host: &host,
            timestamp: &timestamp_text,
            nonce: &nonce,
            signature: &signature,
            version: request.version,
            has_body: request.body.is_some(),
        },
    )?;
    let mut builder = context.http.request(request.method, url).headers(headers);
    if let Some(body) = request.body.take() {
        // Preserve the zeroizing allocation until all transport-owned Bytes
        // references drop. The HTTP/TLS implementations can still copy bytes
        // into internal transmission buffers (tracked in issue #2).
        builder = builder.body(Bytes::from_owner(body));
    }
    // Recheck the observed token after local preparation and immediately
    // before committing admission or sending. If it expired during signing or
    // header construction, return the typed expiry error while the permit is
    // still uncommitted so dropping it refunds the window entry.
    if let Some(token) = context.access_token {
        let now = context.clock.now();
        if !token.is_usable_at(now) {
            return Err(Error::TokenExpired {
                status: token.status().clone(),
                expires_at: token.expires_at(),
                now,
            });
        }
    }
    // Explicitly clearing a token during local preparation supersedes its
    // authentication attempt. Recheck authority before committing admission.
    if context
        .auth_superseded
        .is_some_and(|superseded| superseded())
    {
        return Err(Error::AuthenticationSuperseded { token: None });
    }
    // Commit the rate admission immediately before the outbound attempt. Any
    // earlier return drops the uncommitted permit and refunds its window entry;
    // an elapsed admission deadline is refused here and never sent.
    permit
        .commit()
        .map_err(|refused| rate_limit_error(request.operation, refused))?;
    let response = builder.send().await.map_err(|error| Error::Transport {
        operation: request.operation,
        category: if error.is_timeout() {
            TransportFailure::ResponseHeadersTimeout
        } else {
            TransportFailure::ResponseHeadersFailed
        },
    })?;

    let status = response.status();
    let request_id = response
        .headers()
        .get(HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
        .map(|value| VenueMessage::new(value.to_owned()));
    let retry_after = retry_after_header(response.headers(), context.clock.now());
    // Observe the provider's cooldown immediately, even if reading the
    // response body fails or the calling future is subsequently cancelled.
    if let Some(delay) = retry_after {
        context.rate_limiter.apply_cooldown(delay);
    }
    match read_bounded_response(request.operation, response, context.response_limit).await {
        // The documented config/create/check operations return HTTP 200 on
        // success. A different 2xx response is not their acceptance evidence.
        Ok(body) if status == reqwest::StatusCode::OK => Ok(SignedResponse {
            operation: request.operation,
            status: status.as_u16(),
            request_id,
            retry_after,
            body,
        }),
        Ok(body) => Err(http_error(
            request.operation,
            status.as_u16(),
            request_id,
            retry_after,
            &body,
        )),
        Err(body_error) => Err(Error::HttpBodyUnreadable {
            operation: request.operation,
            status: status.as_u16(),
            request_id,
            retry_after,
            body_error: Box::new(body_error),
        }),
    }
}

pub(super) fn build_http_client(timeout: Duration) -> Result<reqwest::Client, Error> {
    let roots = webpki_roots::TLS_SERVER_ROOTS
        .iter()
        .cloned()
        .collect::<rustls::RootCertStore>();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Configuration(ConfigurationError::TlsSetup))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connection_verbose(false)
        .http1_only()
        // hyper-util 0.1.22's legacy pooled client retries a disrupted
        // pre-write request on a reused connection independently of reqwest's
        // retry policy. Disabling the pool prevents that retry path; task
        // teardown and residual transport buffers are tracked in issue #2.
        .pool_max_idle_per_host(0)
        .timeout(timeout)
        .build()
        .map_err(|_| Error::Configuration(ConfigurationError::HttpClientBuild))
}

pub(super) fn generate_nonce() -> Result<String, Error> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Randomness)?;
    let mut nonce = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        nonce.push(char::from(HEX[usize::from(byte >> 4)]));
        nonce.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok(nonce)
}

struct HeaderInput<'a> {
    host: &'a str,
    timestamp: &'a str,
    nonce: &'a str,
    signature: &'a str,
    version: &'a str,
    has_body: bool,
}

fn request_headers(
    context: &TransportContext<'_>,
    input: &HeaderInput<'_>,
) -> Result<HeaderMap, Error> {
    let mut headers = HeaderMap::new();
    insert_header(
        &mut headers,
        HeaderName::from_static(HEADER_APP_KEY),
        context.credentials.app_key(),
        true,
    )?;
    insert_header(
        &mut headers,
        HeaderName::from_static(HEADER_TIMESTAMP),
        input.timestamp,
        false,
    )?;
    insert_header(
        &mut headers,
        HeaderName::from_static(HEADER_SIGNATURE_ALGORITHM),
        SIGNATURE_ALGORITHM,
        false,
    )?;
    insert_header(
        &mut headers,
        HeaderName::from_static(HEADER_SIGNATURE_VERSION),
        SIGNATURE_VERSION,
        false,
    )?;
    insert_header(
        &mut headers,
        HeaderName::from_static(HEADER_NONCE),
        input.nonce,
        false,
    )?;
    insert_header(
        &mut headers,
        HeaderName::from_static(HEADER_VERSION),
        input.version,
        false,
    )?;
    insert_header(
        &mut headers,
        HeaderName::from_static(HEADER_SIGNATURE),
        input.signature,
        true,
    )?;
    insert_header(
        &mut headers,
        HeaderName::from_static(HEADER_HOST),
        input.host,
        false,
    )?;
    insert_header(&mut headers, header::USER_AGENT, USER_AGENT, false)?;
    if let Some(token) = context.access_token {
        insert_header(
            &mut headers,
            HeaderName::from_static(HEADER_ACCESS_TOKEN),
            token.expose_sensitive_token(),
            true,
        )?;
    }
    if input.has_body {
        insert_header(
            &mut headers,
            header::CONTENT_TYPE,
            "application/json",
            false,
        )?;
    }
    Ok(headers)
}

fn host_header_value(url: &url::Url) -> Result<String, Error> {
    let host = url
        .host_str()
        .ok_or(Error::Configuration(ConfigurationError::InvalidEndpoint))?;
    let mut value = host.to_owned();
    if let Some(port) = url.port() {
        value.push(':');
        value.push_str(&port.to_string());
    }
    Ok(value)
}

fn format_timestamp(timestamp: jiff::Timestamp) -> Result<String, Error> {
    jiff::fmt::strtime::format("%Y-%m-%dT%H:%M:%SZ", timestamp).map_err(|_| Error::Signing)
}

fn insert_header(
    headers: &mut HeaderMap,
    name: HeaderName,
    value: &str,
    sensitive: bool,
) -> Result<(), Error> {
    let mut header = if sensitive {
        let bytes = Bytes::from_owner(Zeroizing::new(value.as_bytes().to_vec()));
        HeaderValue::from_maybe_shared(bytes)
    } else {
        HeaderValue::from_str(value)
    }
    .map_err(|_| Error::Validation(ValidationError::RequestHeader))?;
    header.set_sensitive(sensitive);
    headers.insert(name, header);
    Ok(())
}

async fn read_bounded_response(
    operation: &'static str,
    response: reqwest::Response,
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let length = match response.content_length() {
        Some(length) => usize::try_from(length)
            .ok()
            .filter(|length| *length <= limit)
            .ok_or(Error::ResponseTooLarge { operation, limit })?,
        None => 0,
    };
    let mut stream = response.bytes_stream();
    let mut body = allocate_response_buffer(operation, length)?;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| Error::Transport {
            operation,
            category: if error.is_timeout() {
                TransportFailure::ResponseBodyTimeout
            } else {
                TransportFailure::ResponseBodyFailed
            },
        })?;
        let next = body
            .len()
            .checked_add(chunk.len())
            .ok_or(Error::ResponseTooLarge { operation, limit })?;
        if next > limit {
            return Err(Error::ResponseTooLarge { operation, limit });
        }
        if next > body.capacity() {
            // Growing a Vec containing sensitive bytes may free the prior
            // allocation without wiping it. Allocate empty storage, copy the
            // initialized bytes, then let the prior zeroizing owner wipe its
            // allocation before freeing it. Never grow beyond the size bound.
            let requested = next.max(body.capacity().saturating_mul(2).min(limit));
            let mut replacement = allocate_response_buffer(operation, requested)?;
            replacement.extend_from_slice(body.as_slice());
            body = replacement;
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn allocate_response_buffer(
    operation: &'static str,
    requested: usize,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let mut buffer = Zeroizing::new(Vec::new());
    buffer
        .try_reserve_exact(requested)
        .map_err(|source| Error::ResponseAllocationFailed {
            operation,
            requested,
            source,
        })?;
    Ok(buffer)
}

fn retry_after_header(headers: &HeaderMap, now: jiff::Timestamp) -> Option<Duration> {
    let value = headers.get(header::RETRY_AFTER)?;
    let text = value.to_str().ok()?.trim();
    if let Ok(seconds) = text.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let retry_at = jiff::fmt::rfc2822::parse(text).ok()?.timestamp();
    if retry_at <= now {
        return Some(Duration::ZERO);
    }
    Duration::try_from(retry_at.duration_since(now)).ok()
}

/// A known error-envelope field, decoded without retaining unknown shapes.
///
/// String values stay in zeroizing storage until moved into the typed error.
/// Unsupported JSON shapes are consumed without allocating their contents.
enum EnvelopeField {
    String(Zeroizing<String>),
    Number(serde_json::Number),
    Other,
}

impl<'de> Deserialize<'de> for EnvelopeField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct FieldVisitor;

        impl<'de> Visitor<'de> for FieldVisitor {
            type Value = EnvelopeField;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(EnvelopeField::String(Zeroizing::new(value.to_owned())))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(EnvelopeField::String(Zeroizing::new(value)))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(EnvelopeField::Number(serde_json::Number::from(value)))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(EnvelopeField::Number(serde_json::Number::from(value)))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(serde_json::Number::from_f64(value)
                    .map_or(EnvelopeField::Other, EnvelopeField::Number))
            }

            fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(EnvelopeField::Other)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(EnvelopeField::Other)
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(EnvelopeField::Other)
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(EnvelopeField::Other)
            }
        }

        deserializer.deserialize_any(FieldVisitor)
    }
}

enum EnvelopeKey {
    ErrorCode,
    Code,
    Message,
    Msg,
    Unknown,
}

impl<'de> Deserialize<'de> for EnvelopeKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct KeyVisitor;

        impl Visitor<'_> for KeyVisitor {
            type Value = EnvelopeKey;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object key")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Ok(match value {
                    "error_code" => EnvelopeKey::ErrorCode,
                    "code" => EnvelopeKey::Code,
                    "message" => EnvelopeKey::Message,
                    "msg" => EnvelopeKey::Msg,
                    _ => EnvelopeKey::Unknown,
                })
            }
        }

        deserializer.deserialize_identifier(KeyVisitor)
    }
}

/// Known provider error fields; unknown fields are skipped without retention.
#[derive(Default)]
struct HttpErrorEnvelope {
    error_code: Option<EnvelopeField>,
    code: Option<EnvelopeField>,
    message: Option<EnvelopeField>,
    msg: Option<EnvelopeField>,
}

impl<'de> Deserialize<'de> for HttpErrorEnvelope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct EnvelopeVisitor;

        impl<'de> Visitor<'de> for EnvelopeVisitor {
            type Value = HttpErrorEnvelope;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON error envelope object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut envelope = HttpErrorEnvelope::default();
                while let Some(key) = map.next_key::<EnvelopeKey>()? {
                    let field = match key {
                        EnvelopeKey::ErrorCode => &mut envelope.error_code,
                        EnvelopeKey::Code => &mut envelope.code,
                        EnvelopeKey::Message => &mut envelope.message,
                        EnvelopeKey::Msg => &mut envelope.msg,
                        EnvelopeKey::Unknown => {
                            map.next_value::<IgnoredAny>()?;
                            continue;
                        }
                    };
                    if field.is_some() {
                        // Conflicting copies of a field cannot establish an
                        // authoritative code or message. Keep other evidence.
                        map.next_value::<IgnoredAny>()?;
                        *field = Some(EnvelopeField::Other);
                    } else {
                        *field = Some(map.next_value()?);
                    }
                }
                Ok(envelope)
            }
        }

        deserializer.deserialize_map(EnvelopeVisitor)
    }
}

fn http_error(
    operation: &'static str,
    status: u16,
    request_id: Option<VenueMessage>,
    retry_after: Option<Duration>,
    body: &[u8],
) -> Error {
    let HttpErrorEnvelope {
        error_code,
        code,
        message,
        msg,
    } = serde_json::from_slice::<HttpErrorEnvelope>(body).unwrap_or_default();
    let error_code = match error_code {
        Some(field) => scalar_text(field),
        None => code.and_then(scalar_text),
    };
    let message = match message {
        Some(field) => venue_message(field),
        None => msg.and_then(venue_message),
    };
    Error::Http {
        operation,
        status,
        error_code,
        request_id,
        retry_after,
        message,
    }
}

fn take_string(mut text: Zeroizing<String>) -> String {
    std::mem::take(&mut *text)
}

fn scalar_text(field: EnvelopeField) -> Option<VenueMessage> {
    match field {
        EnvelopeField::String(text) => Some(VenueMessage::new(take_string(text))),
        EnvelopeField::Number(number) => Some(VenueMessage::new(number.to_string())),
        EnvelopeField::Other => None,
    }
}

fn venue_message(field: EnvelopeField) -> Option<VenueMessage> {
    match field {
        EnvelopeField::String(text) => Some(VenueMessage::new(take_string(text))),
        EnvelopeField::Number(_) | EnvelopeField::Other => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope_parts(body: &[u8]) -> (Option<String>, Option<String>) {
        let error = http_error("create_token", 417, None, None, body);
        match error {
            Error::Http {
                error_code,
                message,
                ..
            } => (
                error_code.map(|code| code.expose_sensitive_text().to_owned()),
                message.map(|message| message.expose_sensitive_text().to_owned()),
            ),
            other => panic!("fixture must produce an HTTP error: {other:?}"),
        }
    }

    #[test]
    fn timestamp_format_is_utc_seconds_without_fraction() {
        let timestamp = jiff::Timestamp::from_second(1_700_000_000)
            .unwrap_or_else(|error| panic!("fixture timestamp must be valid: {error}"));
        assert_eq!(
            format_timestamp(timestamp).unwrap_or_else(|error| panic!("format failed: {error}")),
            "2023-11-14T22:13:20Z"
        );
    }

    #[test]
    fn generated_nonces_are_32_lowercase_hex_characters_and_vary() {
        let first = generate_nonce().unwrap_or_else(|error| panic!("nonce failed: {error}"));
        let second = generate_nonce().unwrap_or_else(|error| panic!("nonce failed: {error}"));
        assert_eq!(first.len(), 32);
        assert!(
            first
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_ne!(first, second);
    }

    #[test]
    fn http_error_redacts_message_text_and_retains_safe_evidence() {
        let error = http_error(
            "create_token",
            417,
            Some(VenueMessage::new("request-123".to_owned())),
            Some(Duration::from_secs(120)),
            br#"{"error_code":"VERIFY_FAILURE_EXCEED_LIMIT","message":"sensitive detail"}"#,
        );
        assert!(matches!(
            &error,
            Error::Http {
                operation: "create_token",
                status: 417,
                error_code: Some(code),
                request_id: Some(request_id),
                retry_after: Some(retry_after),
                ..
            } if code == "VERIFY_FAILURE_EXCEED_LIMIT"
                && request_id == "request-123"
                && *retry_after == Duration::from_secs(120)
        ));
        assert!(!format!("{error} {error:?}").contains("sensitive detail"));
        assert_eq!(error.error_code(), Some("VERIFY_FAILURE_EXCEED_LIMIT"));
        if let Error::Http {
            message: Some(message),
            ..
        } = &error
        {
            assert_eq!(message.expose_sensitive_text(), "sensitive detail");
        } else {
            panic!("fixture error must retain the provider message");
        }
    }

    #[test]
    fn retry_after_header_parses_delta_seconds_and_http_date() {
        let now = jiff::Timestamp::from_second(1_700_000_000)
            .unwrap_or_else(|error| panic!("fixture timestamp must be valid: {error}"));
        let mut headers = HeaderMap::new();
        assert_eq!(retry_after_header(&headers, now), None);
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("120"));
        assert_eq!(
            retry_after_header(&headers, now),
            Some(Duration::from_secs(120))
        );
        headers.insert(
            header::RETRY_AFTER,
            HeaderValue::from_static("Tue, 14 Nov 2023 22:14:20 GMT"),
        );
        assert_eq!(
            retry_after_header(&headers, now),
            Some(Duration::from_secs(60))
        );
        headers.insert(
            header::RETRY_AFTER,
            HeaderValue::from_static("Tue, 14 Nov 2023 22:13:20 GMT"),
        );
        assert_eq!(retry_after_header(&headers, now), Some(Duration::ZERO));
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("later"));
        assert_eq!(retry_after_header(&headers, now), None);
    }

    #[test]
    fn http_error_envelope_prefers_documented_fields_and_tolerates_shapes() {
        assert_eq!(
            envelope_parts(br#"{"error_code":"E1","code":"E2","message":"m1","msg":"m2"}"#),
            (Some("E1".to_owned()), Some("m1".to_owned()))
        );
        assert_eq!(
            envelope_parts(br#"{"code":"E2","msg":"m2"}"#),
            (Some("E2".to_owned()), Some("m2".to_owned()))
        );
        assert_eq!(
            envelope_parts(br#"{"error_code":42,"code":"E2"}"#),
            (Some("42".to_owned()), None)
        );
        assert_eq!(
            envelope_parts(br#"{"code":1.5}"#),
            (Some("1.5".to_owned()), None)
        );
        assert_eq!(
            envelope_parts(
                br#"{"error_code":"E1","error_code":"E2","message":"m1","message":"m2"}"#
            ),
            (None, None)
        );
        assert_eq!(
            envelope_parts(br#"{"error_code":"E1","message":"m1","message":"m2"}"#),
            (Some("E1".to_owned()), None)
        );
        for body in [
            br#"{"error_code":null,"code":"E2"}"#.as_slice(),
            br#"{"error_code":true,"code":"E2"}"#.as_slice(),
            br#"{"error_code":["E1"],"code":"E2"}"#.as_slice(),
            br#"{"error_code":{"value":"E1"},"code":"E2"}"#.as_slice(),
            br#"{"message":null,"msg":"m2"}"#.as_slice(),
            br#"{"message":7,"msg":"m2"}"#.as_slice(),
            br#"{"message":["m1"],"msg":"m2"}"#.as_slice(),
            br#"{"message":{"text":"m1"},"msg":"m2"}"#.as_slice(),
            br#"{"msg":7}"#.as_slice(),
            br#"{"future":"secret"}"#.as_slice(),
            b"[]".as_slice(),
            b"\"text\"".as_slice(),
            b"not-json".as_slice(),
        ] {
            assert_eq!(
                envelope_parts(body),
                (None, None),
                "unsupported envelope shape must not fall back or fail parsing: {}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn http_error_envelope_ignores_unknown_fields_without_exposing_them() {
        let error = http_error(
            "create_token",
            417,
            None,
            None,
            br#"{"message":"sensitive detail","future":{"token":"unknown secret","nested":[1,2]},"future_text":"another secret"}"#,
        );
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("sensitive detail"));
        assert!(!rendered.contains("unknown secret"));
        assert!(!rendered.contains("another secret"));
        assert!(matches!(
            &error,
            Error::Http {
                message: Some(message),
                ..
            } if message.expose_sensitive_text() == "sensitive detail"
        ));
    }

    #[test]
    fn url_query_pairs_follow_canonical_query_order() {
        let mut query = BTreeMap::new();
        query.insert("b".to_owned(), vec!["2".to_owned(), "1".to_owned()]);
        query.insert("a".to_owned(), vec!["x".to_owned()]);
        query.insert("unused".to_owned(), Vec::new());
        let mut url = url::Url::parse("https://example.test/openapi/config")
            .unwrap_or_else(|error| panic!("fixture URL must be valid: {error}"));
        let canonical = canonical_query(&query);
        append_query_pairs(&mut url, &canonical);
        assert_eq!(
            url.as_str(),
            "https://example.test/openapi/config?a=x&b=1&b=2"
        );
    }

    struct FixedClock(jiff::Timestamp);

    impl Clock for FixedClock {
        fn now(&self) -> jiff::Timestamp {
            self.0
        }
    }

    struct CapturedRequest {
        target: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    fn read_captured_request(stream: &mut std::net::TcpStream) -> CapturedRequest {
        use std::io::Read as _;

        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        let header_end = loop {
            let read = stream
                .read(&mut buffer)
                .unwrap_or_else(|error| panic!("fixture request read failed: {error}"));
            assert!(
                read != 0,
                "fixture request ended before its header terminator"
            );
            request.extend_from_slice(&buffer[..read]);
            if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let text = String::from_utf8(request[..header_end].to_vec())
            .unwrap_or_else(|error| panic!("fixture request headers must be UTF-8: {error}"));
        let mut lines = text.split("\r\n");
        let request_line = lines
            .next()
            .unwrap_or_else(|| panic!("fixture request must have a request line"));
        let target = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_else(|| panic!("fixture request line must have a target"))
            .to_owned();
        let headers = lines
            .take_while(|line| !line.is_empty())
            .filter_map(|line| {
                line.split_once(':').map(|(name, value)| {
                    (name.trim().to_ascii_lowercase(), value.trim().to_owned())
                })
            })
            .collect::<Vec<_>>();
        let content_length = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .map_or(0, |(_, value)| {
                value
                    .parse::<usize>()
                    .unwrap_or_else(|error| panic!("fixture content-length must parse: {error}"))
            });
        let mut body = request[header_end..].to_vec();
        while body.len() < content_length {
            let read = stream
                .read(&mut buffer)
                .unwrap_or_else(|error| panic!("fixture request body read failed: {error}"));
            assert!(
                read != 0,
                "fixture request ended before its declared body was read"
            );
            body.extend_from_slice(&buffer[..read]);
        }
        body.truncate(content_length);
        CapturedRequest {
            target,
            headers,
            body,
        }
    }

    const EMPTY_JSON_RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}";

    fn spawn_single_request_capture(
        response: &'static [u8],
    ) -> (
        std::net::SocketAddr,
        std::thread::JoinHandle<CapturedRequest>,
    ) {
        use std::{io::Write as _, net::TcpListener, thread, time::Instant as StdInstant};

        let listener = TcpListener::bind("127.0.0.1:0")
            .unwrap_or_else(|error| panic!("fixture listener must bind: {error}"));
        listener
            .set_nonblocking(true)
            .unwrap_or_else(|error| panic!("fixture listener must be non-blocking: {error}"));
        let address = listener
            .local_addr()
            .unwrap_or_else(|error| panic!("fixture listener must have an address: {error}"));
        let handle = thread::spawn(move || {
            let accept_deadline = StdInstant::now() + Duration::from_secs(5);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            StdInstant::now() < accept_deadline,
                            "fixture request was not sent within the test bound"
                        );
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("fixture listener accept failed: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap_or_else(|error| panic!("fixture stream timeout must be set: {error}"));
            let captured = read_captured_request(&mut stream);
            stream
                .write_all(response)
                .unwrap_or_else(|error| panic!("fixture response write failed: {error}"));
            stream
                .flush()
                .unwrap_or_else(|error| panic!("fixture response flush failed: {error}"));
            captured
        });
        (address, handle)
    }

    #[tokio::test]
    async fn query_bearing_signed_request_pins_url_order_to_signing_canonical_order() {
        let (address, server) = spawn_single_request_capture(EMPTY_JSON_RESPONSE);
        let host = address.to_string();
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let endpoints = Endpoints::custom(&format!("http://{address}/"))
            .unwrap_or_else(|error| panic!("fixture endpoint must be valid: {error}"));
        let http = build_http_client(Duration::from_secs(5))
            .unwrap_or_else(|error| panic!("fixture HTTP client must build: {error}"));
        let clock = FixedClock(
            jiff::Timestamp::from_second(1_700_000_000)
                .unwrap_or_else(|error| panic!("fixture timestamp must be valid: {error}")),
        );
        let nonce_source = || Ok("fixed-nonce-123".to_owned());
        let limiter = RateLimiter::default();
        let context = TransportContext {
            credentials: &credentials,
            endpoints: &endpoints,
            http: &http,
            response_limit: 1024,
            rate_limiter: &limiter,
            clock: &clock,
            nonce_source: &nonce_source,
            access_token: None,
            auth_superseded: None,
        };

        let mut query = BTreeMap::new();
        query.insert("b".to_owned(), vec!["2".to_owned(), "1".to_owned()]);
        query.insert("a".to_owned(), vec!["x".to_owned()]);
        query.insert("unused".to_owned(), Vec::new());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let permit = limiter
            .acquire_until(RateLimitKind::Auth, deadline)
            .await
            .unwrap_or_else(|error| panic!("fixture admission must succeed: {error}"));
        let body = execute_signed(
            &context,
            SignedRequest {
                operation: "query_fixture",
                admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
                method: Method::GET,
                path: "/openapi/config",
                version: "v3",
                query: &query,
                body: None,
            },
            permit,
        )
        .await
        .unwrap_or_else(|error| panic!("fixture signed request must succeed: {error}"));
        assert_eq!(body.body.as_slice(), b"{}");

        let captured = server
            .join()
            .unwrap_or_else(|_| panic!("fixture capture thread must not panic"));
        assert_eq!(captured.target, "/openapi/config?a=x&b=1&b=2");
        let expected_query = vec![("a", vec!["x"]), ("b", vec!["1", "2"])];
        let expected_signature = sign(
            &credentials,
            &SigningInputs {
                host: &host,
                path: "/openapi/config",
                query: &expected_query,
                body: None,
                timestamp: "2023-11-14T22:13:20Z",
                nonce: "fixed-nonce-123",
            },
        )
        .unwrap_or_else(|error| panic!("expected fixture signature must compute: {error}"));
        let signature = captured
            .headers
            .iter()
            .find(|(name, _)| name == "x-signature")
            .map_or_else(
                || panic!("fixture request must carry x-signature"),
                |(_, value)| value.as_str(),
            );
        assert_eq!(
            signature,
            expected_signature.as_str(),
            "the transmitted URL order and signing canonical order must agree"
        );
    }

    #[tokio::test]
    async fn body_bearing_signed_request_sends_the_zeroizing_body_and_signs_it() {
        let (address, server) = spawn_single_request_capture(EMPTY_JSON_RESPONSE);
        let host = address.to_string();
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("fixture credentials must build: {error}"));
        let endpoints = Endpoints::custom(&format!("http://{address}/"))
            .unwrap_or_else(|error| panic!("fixture endpoint must be valid: {error}"));
        let http = build_http_client(Duration::from_secs(5))
            .unwrap_or_else(|error| panic!("fixture HTTP client must build: {error}"));
        let clock = FixedClock(
            jiff::Timestamp::from_second(1_700_000_000)
                .unwrap_or_else(|error| panic!("fixture timestamp must be valid: {error}")),
        );
        let nonce_source = || Ok("fixed-nonce-123".to_owned());
        let limiter = RateLimiter::default();
        let context = TransportContext {
            credentials: &credentials,
            endpoints: &endpoints,
            http: &http,
            response_limit: 1024,
            rate_limiter: &limiter,
            clock: &clock,
            nonce_source: &nonce_source,
            access_token: None,
            auth_superseded: None,
        };
        let expected_body = br#"{"token":"33333333333333333333333333333333"}"#.to_vec();
        let query = BTreeMap::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let permit = limiter
            .acquire_until(RateLimitKind::Auth, deadline)
            .await
            .unwrap_or_else(|error| panic!("fixture admission must succeed: {error}"));
        let response_body = execute_signed(
            &context,
            SignedRequest {
                operation: "body_fixture",
                admission: AdmissionClass::Ordinary(RateLimitKind::Auth),
                method: Method::POST,
                path: "/auth/tokens/check",
                version: "v3",
                query: &query,
                body: Some(Zeroizing::new(expected_body.clone())),
            },
            permit,
        )
        .await
        .unwrap_or_else(|error| panic!("fixture signed request must succeed: {error}"));
        assert_eq!(response_body.body.as_slice(), b"{}");

        let captured = server
            .join()
            .unwrap_or_else(|_| panic!("fixture capture thread must not panic"));
        assert_eq!(captured.body, expected_body);
        assert_eq!(
            captured
                .headers
                .iter()
                .find(|(name, _)| name == "content-type")
                .map(|(_, value)| value.as_str()),
            Some("application/json"),
            "a body-bearing request must carry the JSON content type"
        );
        let expected_query: Vec<(&str, Vec<&str>)> = Vec::new();
        let expected_signature = sign(
            &credentials,
            &SigningInputs {
                host: &host,
                path: "/auth/tokens/check",
                query: &expected_query,
                body: Some(expected_body.as_slice()),
                timestamp: "2023-11-14T22:13:20Z",
                nonce: "fixed-nonce-123",
            },
        )
        .unwrap_or_else(|error| panic!("expected fixture signature must compute: {error}"));
        let signature = captured
            .headers
            .iter()
            .find(|(name, _)| name == "x-signature")
            .map_or_else(
                || panic!("fixture request must carry x-signature"),
                |(_, value)| value.as_str(),
            );
        assert_eq!(
            signature,
            expected_signature.as_str(),
            "the transmitted body and signing body must be the same bytes"
        );
    }

    #[test]
    fn insert_header_reports_typed_validation_failure_without_inserting() {
        let mut headers = HeaderMap::new();
        let error = insert_header(
            &mut headers,
            HeaderName::from_static("x-fixture"),
            "invalid\nvalue",
            false,
        )
        .err()
        .unwrap_or_else(|| panic!("invalid header value must be refused"));
        assert!(matches!(
            error,
            Error::Validation(ValidationError::RequestHeader)
        ));
        assert!(headers.is_empty());
    }

    #[tokio::test]
    async fn truncated_success_response_retains_http_evidence() {
        use crate::Client;

        let (address, server) = spawn_single_request_capture(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nx-request-id: synthetic-id\r\nConnection: close\r\n\r\n{",
        );
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .expect("fixture credentials must be valid");
        let endpoints = Endpoints::custom(&format!("http://{address}/"))
            .expect("fixture endpoint must be valid");
        let client = Client::builder(credentials, endpoints)
            .request_timeout(Duration::from_secs(5))
            .build()
            .expect("fixture client must be valid");
        let error = client
            .config()
            .await
            .expect_err("truncated response must fail");
        let request = server.join().expect("fixture capture thread must join");
        assert_eq!(request.target, "/openapi/config");
        assert_eq!(error.request_id(), Some("synthetic-id"));
        assert!(matches!(
            error,
            Error::HttpBodyUnreadable { status: 200, body_error, .. }
                if matches!(body_error.as_ref(), Error::Transport {
                    operation: "config",
                    category: TransportFailure::ResponseBodyFailed,
                })
        ));
    }

    #[test]
    fn unrepresentable_response_buffer_allocation_is_a_typed_failure() {
        assert!(matches!(
            allocate_response_buffer("config", usize::MAX),
            Err(Error::ResponseAllocationFailed {
                operation: "config",
                requested: usize::MAX,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn split_chunk_response_obeys_streaming_size_bound() {
        use crate::Client;

        const RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nx-request-id: synthetic-id\r\nConnection: close\r\n\r\ne\r\n{\"token_check_\r\nf\r\nenabled\":false}\r\n0\r\n\r\n";

        for limit in [29, 28] {
            let (address, server) = spawn_single_request_capture(RESPONSE);
            let credentials = Credentials::new("synthetic-key", "synthetic-secret")
                .expect("fixture credentials must be valid");
            let endpoints = Endpoints::custom(&format!("http://{address}/"))
                .expect("fixture endpoint must be valid");
            let client = Client::builder(credentials, endpoints)
                .response_limit(limit)
                .request_timeout(Duration::from_secs(5))
                .build()
                .expect("fixture client must be valid");
            let result = client.config().await;
            let request = server.join().expect("fixture capture thread must join");
            assert_eq!(request.target, "/openapi/config");
            if limit == 29 {
                assert!(
                    !result
                        .expect("exactly bounded split response must decode")
                        .token_check_enabled
                );
            } else {
                let error = result.expect_err("streaming size bound must refuse");
                assert_eq!(error.request_id(), Some("synthetic-id"));
                assert!(matches!(
                    error,
                    Error::HttpBodyUnreadable { status: 200, body_error, .. }
                        if matches!(body_error.as_ref(), Error::ResponseTooLarge {
                            operation: "config",
                            limit: 28,
                        })
                ));
            }
        }
    }
}
