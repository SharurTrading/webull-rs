// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Signed request transport and bounded HTTP responses.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use futures_util::StreamExt as _;
use reqwest::{
    Method,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{
    auth::{
        Credentials, HEADER_APP_KEY, HEADER_HOST, HEADER_NONCE, HEADER_SIGNATURE_ALGORITHM,
        HEADER_SIGNATURE_VERSION, HEADER_TIMESTAMP, SIGNATURE_ALGORITHM, SIGNATURE_VERSION,
        SigningInputs, canonical_query, sign,
    },
    core::{
        Clock, ConfigurationError, Endpoints, Error, RateLimitKind, TransportFailure,
        ValidationError, VenueMessage,
    },
};

const HEADER_SIGNATURE: &str = "x-signature";
const HEADER_VERSION: &str = "x-version";
const HEADER_ACCESS_TOKEN: &str = "x-access-token";
const HEADER_REQUEST_ID: &str = "x-request-id";
const USER_AGENT: &str = concat!("webull-client/", env!("CARGO_PKG_VERSION"));

pub(super) struct SignedRequest<'a> {
    pub(super) operation: &'static str,
    pub(super) limit: RateLimitKind,
    pub(super) method: Method,
    pub(super) path: &'static str,
    pub(super) version: &'static str,
    pub(super) query: &'a BTreeMap<String, Vec<String>>,
    pub(super) body: Option<&'a [u8]>,
}

pub(super) struct TransportContext<'a> {
    pub(super) credentials: &'a Credentials,
    pub(super) endpoints: &'a Endpoints,
    pub(super) http: &'a reqwest::Client,
    pub(super) response_limit: usize,
    pub(super) clock: &'a dyn Clock,
    pub(super) nonce_source: &'a (dyn Fn() -> Result<String, Error> + Send + Sync),
    pub(super) access_token: Option<&'a str>,
}

fn append_query_pairs(url: &mut url::Url, query: &BTreeMap<String, Vec<String>>) {
    if query.is_empty() {
        return;
    }
    let mut pairs = url.query_pairs_mut();
    for (name, values) in canonical_query(query) {
        for value in values {
            pairs.append_pair(name, value);
        }
    }
}

pub(super) async fn execute_signed(
    context: &TransportContext<'_>,
    request: SignedRequest<'_>,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let mut url = context.endpoints.url(request.path)?;
    append_query_pairs(&mut url, request.query);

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
            query: request.query,
            body: request.body,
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
    if let Some(body) = request.body {
        builder = builder.body(body.to_vec());
    }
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
        .map(str::to_owned);
    let retry_after = retry_after_header(response.headers(), context.clock.now());
    match read_bounded_response(request.operation, response, context.response_limit).await {
        Ok(body) if status.is_success() => Ok(body),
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
        .http1_only()
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(4)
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
            token,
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
    let mut header = HeaderValue::from_str(value)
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
    let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
    if response
        .content_length()
        .is_some_and(|length| length > limit_u64)
    {
        return Err(Error::ResponseTooLarge { operation, limit });
    }
    let mut stream = response.bytes_stream();
    let mut body = Zeroizing::new(Vec::new());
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
        body.extend_from_slice(&chunk);
    }
    Ok(body)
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

fn http_error(
    operation: &'static str,
    status: u16,
    request_id: Option<String>,
    retry_after: Option<Duration>,
    body: &[u8],
) -> Error {
    let mut value = serde_json::from_slice::<Value>(body).ok();
    let error_code = value.as_mut().and_then(|value| {
        let object = value.as_object_mut()?;
        let code = object
            .remove("error_code")
            .or_else(|| object.remove("code"))?;
        scalar_text(&code)
    });
    let message = value.as_mut().and_then(|value| {
        let object = value.as_object_mut()?;
        let text = object.remove("message").or_else(|| object.remove("msg"))?;
        match text {
            Value::String(text) => Some(VenueMessage::new(text)),
            _ => None,
        }
    });
    Error::Http {
        operation,
        status,
        error_code,
        request_id,
        retry_after,
        message,
    }
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Some("request-123".to_owned()),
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
    fn url_query_pairs_follow_canonical_query_order() {
        let mut query = BTreeMap::new();
        query.insert("b".to_owned(), vec!["2".to_owned(), "1".to_owned()]);
        query.insert("a".to_owned(), vec!["x".to_owned()]);
        query.insert("unused".to_owned(), Vec::new());
        let mut url = url::Url::parse("https://example.test/openapi/config")
            .unwrap_or_else(|error| panic!("fixture URL must be valid: {error}"));
        append_query_pairs(&mut url, &query);
        assert_eq!(
            url.as_str(),
            "https://example.test/openapi/config?a=x&b=1&b=2"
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
}
