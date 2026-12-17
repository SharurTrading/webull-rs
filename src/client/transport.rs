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

use crate::{
    auth::{Credentials, SIGNATURE_ALGORITHM, SIGNATURE_VERSION, SigningInputs, sign},
    core::{
        Clock, ConfigurationError, Endpoints, Error, RateLimitKind, TransportFailure, VenueMessage,
    },
};

const HEADER_APP_KEY: &str = "x-app-key";
const HEADER_SIGNATURE: &str = "x-signature";
const HEADER_SIGNATURE_ALGORITHM: &str = "x-signature-algorithm";
const HEADER_SIGNATURE_VERSION: &str = "x-signature-version";
const HEADER_TIMESTAMP: &str = "x-timestamp";
const HEADER_NONCE: &str = "x-signature-nonce";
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

pub(super) async fn execute_signed(
    context: &TransportContext<'_>,
    request: SignedRequest<'_>,
) -> Result<Vec<u8>, Error> {
    let mut url = context.endpoints.url(request.path)?;
    if !request.query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (name, values) in request.query {
            let mut sorted = values.clone();
            sorted.sort();
            for value in &sorted {
                pairs.append_pair(name, value);
            }
        }
    }

    let host = host_header_value(&url)?;
    let timestamp_text = format_timestamp(context.clock.now())?;
    let nonce = (context.nonce_source)()?;
    if nonce.is_empty() || nonce.bytes().any(|byte| !(0x21..=0x7e).contains(&byte)) {
        return Err(Error::Signing);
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
    if !status.is_success() {
        let body = read_bounded_response(request.operation, response, context.response_limit)
            .await
            .unwrap_or_default();
        return Err(http_error(
            request.operation,
            status.as_u16(),
            request_id,
            &body,
        ));
    }
    read_bounded_response(request.operation, response, context.response_limit).await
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
    insert_header(&mut headers, header::HOST, input.host, false)?;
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
    let mut header =
        HeaderValue::from_str(value).map_err(|_| Error::Validation("invalid request header"))?;
    header.set_sensitive(sensitive);
    headers.insert(name, header);
    Ok(())
}

async fn read_bounded_response(
    operation: &'static str,
    response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, Error> {
    let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
    if response
        .content_length()
        .is_some_and(|length| length > limit_u64)
    {
        return Err(Error::ResponseTooLarge { operation, limit });
    }
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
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
            .ok_or(Error::Configuration(ConfigurationError::LimitOverflow))?;
        if next > limit {
            return Err(Error::ResponseTooLarge { operation, limit });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn http_error(
    operation: &'static str,
    status: u16,
    request_id: Option<String>,
    body: &[u8],
) -> Error {
    let value = serde_json::from_slice::<Value>(body).ok();
    let error_code = value
        .as_ref()
        .and_then(|value| value.get("error_code").or_else(|| value.get("code")))
        .and_then(scalar_text);
    let message = value
        .as_ref()
        .and_then(|value| value.get("message").or_else(|| value.get("msg")))
        .and_then(|value| value.as_str())
        .map(|text| VenueMessage::new(text.to_owned()));
    Error::Http {
        operation,
        status,
        error_code,
        request_id,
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
            br#"{"error_code":"VERIFY_FAILURE_EXCEED_LIMIT","message":"sensitive detail"}"#,
        );
        assert!(matches!(
            &error,
            Error::Http {
                operation: "create_token",
                status: 417,
                error_code: Some(code),
                request_id: Some(request_id),
                ..
            } if code == "VERIFY_FAILURE_EXCEED_LIMIT" && request_id == "request-123"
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
}
