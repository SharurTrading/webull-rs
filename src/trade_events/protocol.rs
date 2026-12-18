// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Framing and shared provider envelope interpretation for the event channels.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{
    error::{TradeEventError, TradeEventTerminalKind},
    model::{SecretText, TradeEvent, TradeEventChannel, TradeEventMetadata, TradeEventOrder},
};
use crate::{Timestamp, VenueMessage, core::wire, trading_account::AccountId};

type Result<T> = std::result::Result<T, TradeEventError>;
const ORDER_EVENT: u32 = 1024;
const SUBSCRIBE_TYPE: u32 = 1;
const SSE_REQUEST_LIMIT: usize = 1024 * 1024;

fn malformed(field: &'static str) -> TradeEventError {
    TradeEventError::Malformed {
        field,
        metadata: None,
    }
}

fn malformed_envelope(field: &'static str, metadata: TradeEventMetadata) -> TradeEventError {
    TradeEventError::Malformed {
        field,
        metadata: Some(Box::new(metadata)),
    }
}

pub(super) fn append(buffer: &mut Zeroizing<Vec<u8>>, value: &[u8]) -> Result<()> {
    let required = buffer
        .len()
        .checked_add(value.len())
        .ok_or(TradeEventError::Allocation)?;
    if required > buffer.capacity() {
        let capacity = required.max(buffer.capacity().saturating_mul(2));
        let mut replacement = Zeroizing::new(Vec::new());
        replacement
            .try_reserve_exact(capacity)
            .map_err(|_| TradeEventError::Allocation)?;
        replacement.extend_from_slice(buffer);
        *buffer = replacement;
    }
    buffer.extend_from_slice(value);
    Ok(())
}

fn put_varint(mut value: u64, output: &mut Zeroizing<Vec<u8>>) -> Result<()> {
    let mut buf = [0_u8; 10];
    let mut len = 0;
    loop {
        let byte = u8::try_from(value & 0x7f).map_err(|_| malformed("protobuf varint"))?;
        value >>= 7;
        buf[len] = byte | if value == 0 { 0 } else { 0x80 };
        len += 1;
        if value == 0 {
            return append(output, &buf[..len]);
        }
    }
}

/// Returns the exact signed body (protobuf bytes before the gRPC transport
/// envelope, or compact JSON for SSE).
pub(super) fn encode_request(
    channel: TradeEventChannel,
    accounts: &[AccountId],
    timestamp: Timestamp,
) -> Result<Zeroizing<Vec<u8>>> {
    if channel == TradeEventChannel::Sse {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Request<'a> {
            subscribe_type: u32,
            timestamp: i64,
            accounts: &'a [AccountId],
        }
        let encoded = wire::encode(
            "trade_event_subscribe",
            &Request {
                subscribe_type: SUBSCRIBE_TYPE,
                timestamp: timestamp.as_millisecond(),
                accounts,
            },
        )?;
        if encoded.len() > SSE_REQUEST_LIMIT {
            return Err(TradeEventError::RequestTooLarge);
        }
        return Ok(encoded);
    }
    let mut output = Zeroizing::new(Vec::new());
    append(&mut output, &[0x08, 1, 0x10])?;
    put_varint(
        u64::from_ne_bytes(timestamp.as_millisecond().to_ne_bytes()),
        &mut output,
    )?;
    for account in accounts {
        append(&mut output, &[0x2a])?;
        put_varint(
            u64::try_from(account.as_str().len()).map_err(|_| TradeEventError::RequestTooLarge)?,
            &mut output,
        )?;
        append(&mut output, account.as_str().as_bytes())?;
    }
    Ok(output)
}

pub(super) fn grpc_frame(body: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let length = u32::try_from(body.len()).map_err(|_| TradeEventError::RequestTooLarge)?;
    let mut output = Zeroizing::new(Vec::new());
    output
        .try_reserve_exact(
            body.len()
                .checked_add(5)
                .ok_or(TradeEventError::RequestTooLarge)?,
        )
        .map_err(|_| TradeEventError::Allocation)?;
    output.push(0);
    output.extend_from_slice(&length.to_be_bytes());
    output.extend_from_slice(body);
    Ok(output)
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    event_type: Option<u32>,
    subscribe_type: Option<u32>,
    content_type: Option<SecretText>,
    payload: Option<SecretText>,
    request_id: Option<SecretText>,
    timestamp: Option<i64>,
}

pub(super) struct Decoded {
    pub(super) metadata: TradeEventMetadata,
    pub(super) event: TradeEvent,
}

fn metadata(
    envelope: &mut Envelope,
    id: Option<SecretText>,
    retry: Option<Duration>,
) -> Result<TradeEventMetadata> {
    let request_id = envelope.request_id.take().filter(|value| !value.is_empty());
    let invalid_request_id = request_id
        .as_ref()
        .is_some_and(|value| !value.as_str().bytes().all(|byte| byte.is_ascii_graphic()));
    let timestamp = envelope
        .timestamp
        .map(Timestamp::from_millisecond)
        .transpose();
    let invalid_timestamp = timestamp.is_err();
    // A malformed metadata field must not erase independently valid evidence.
    let metadata = TradeEventMetadata {
        event_type: envelope.event_type,
        request_id: request_id
            .filter(|_| !invalid_request_id)
            .map(SecretText::into_message),
        timestamp: timestamp.ok().flatten(),
        subscribe_type: envelope.subscribe_type,
        content_type: envelope
            .content_type
            .take()
            .filter(|value| !value.is_empty())
            .map(SecretText::into_message),
        sse_id: id.map(SecretText::into_message),
        sse_retry: retry,
    };
    if invalid_request_id {
        return Err(malformed_envelope("requestId", metadata));
    }
    if invalid_timestamp {
        return Err(malformed_envelope("timestamp", metadata));
    }
    Ok(metadata)
}

fn interpret(mut envelope: Envelope, kind: u32, metadata: TradeEventMetadata) -> Result<Decoded> {
    let payload = envelope.payload.take().unwrap_or_default();
    let content_type = metadata
        .content_type
        .as_ref()
        .map(VenueMessage::expose_sensitive_text);
    let event = match kind {
        0 => {
            if metadata.subscribe_type != Some(SUBSCRIBE_TYPE) {
                return Err(malformed_envelope("subscribeType", metadata));
            }
            let duration = if payload.is_empty() {
                None
            } else {
                let Ok(millis) = payload.as_str().parse::<u64>() else {
                    return Err(malformed_envelope("subscription duration", metadata));
                };
                Some(Duration::from_millis(millis))
            };
            TradeEvent::SubscriptionAccepted { duration }
        }
        1 => TradeEvent::Heartbeat {
            payload: (!payload.is_empty()).then(|| payload.into_message()),
        },
        2..=4 => {
            let kind = match kind {
                2 => TradeEventTerminalKind::AuthError,
                3 => TradeEventTerminalKind::ConnectionLimit,
                _ => TradeEventTerminalKind::SubscriptionExpired,
            };
            let reason = (!payload.is_empty()).then(|| payload.into_message());
            return Err(TradeEventError::ProviderTerminal {
                kind,
                metadata: Box::new(metadata),
                reason,
            });
        }
        ORDER_EVENT => {
            if metadata.subscribe_type != Some(SUBSCRIBE_TYPE) {
                return Err(malformed_envelope("subscribeType", metadata));
            }
            if content_type != Some("application/json")
                || metadata.timestamp.is_none()
                || metadata.request_id.is_none()
            {
                return Err(malformed_envelope("order envelope", metadata));
            }
            let Ok(wire::Object(order)) =
                serde_json::from_str::<wire::Object<TradeEventOrder>>(payload.as_str())
            else {
                return Err(malformed_envelope("order payload", metadata));
            };
            TradeEvent::Order(Box::new(order))
        }
        _ => {
            return Err(TradeEventError::UnknownEvent {
                code: Some(kind),
                event: None,
                metadata: Some(Box::new(metadata)),
            });
        }
    };
    Ok(Decoded { metadata, event })
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (head, tail) = input
        .split_at_checked(len)
        .ok_or_else(|| malformed("truncated protobuf field"))?;
    *input = tail;
    Ok(head)
}

fn varint(input: &mut &[u8]) -> Result<u64> {
    let mut value = 0_u64;
    for i in 0..10 {
        let (&byte, rest) = input
            .split_first()
            .ok_or_else(|| malformed("truncated protobuf varint"))?;
        *input = rest;
        if i == 9 && byte > 1 {
            return Err(malformed("protobuf varint overflow"));
        }
        value |= u64::from(byte & 0x7f) << (i * 7);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(malformed("protobuf varint overflow"))
}

fn text(input: &mut &[u8]) -> Result<SecretText> {
    let len = usize::try_from(varint(input)?).map_err(|_| malformed("protobuf length"))?;
    let value = take(input, len)?;
    std::str::from_utf8(value)
        .map(|value| SecretText::new(value.to_owned()))
        .map_err(|_| malformed("protobuf string"))
}

fn skip(input: &mut &[u8], wire: u64) -> Result<()> {
    match wire {
        0 => {
            varint(input)?;
        }
        1 => {
            take(input, 8)?;
        }
        2 => {
            let len = usize::try_from(varint(input)?).map_err(|_| malformed("protobuf length"))?;
            take(input, len)?;
        }
        5 => {
            take(input, 4)?;
        }
        _ => return Err(malformed("protobuf wire type")),
    }
    Ok(())
}

fn once<T>(field: &mut Option<T>, value: T, name: &'static str) -> Result<()> {
    if field.replace(value).is_some() {
        return Err(malformed(name));
    }
    Ok(())
}

fn grpc_envelope(mut input: &[u8]) -> Result<Decoded> {
    let mut envelope = Envelope::default();
    while !input.is_empty() {
        let key = varint(&mut input)?;
        let tag = key >> 3;
        let kind = key & 7;
        if tag == 0 || tag > 0x1fff_ffff {
            return Err(malformed("protobuf tag"));
        }
        match (tag, kind) {
            (1, 0) => once(
                &mut envelope.event_type,
                u32::try_from(varint(&mut input)?).map_err(|_| malformed("eventType"))?,
                "eventType",
            )?,
            (2, 0) => once(
                &mut envelope.subscribe_type,
                u32::try_from(varint(&mut input)?).map_err(|_| malformed("subscribeType"))?,
                "subscribeType",
            )?,
            (3, 2) => once(&mut envelope.content_type, text(&mut input)?, "contentType")?,
            (4, 2) => once(&mut envelope.payload, text(&mut input)?, "payload")?,
            (5, 2) => once(&mut envelope.request_id, text(&mut input)?, "requestId")?,
            (6, 0) => once(
                &mut envelope.timestamp,
                i64::from_ne_bytes(varint(&mut input)?.to_ne_bytes()),
                "timestamp",
            )?,
            (1..=6, _) => return Err(malformed("protobuf field wire type")),
            (_, wire) => skip(&mut input, wire)?,
        }
    }
    // Proto3 defines an omitted enum field as zero (SubscribeSuccess).
    let kind = envelope.event_type.unwrap_or(0);
    let metadata = metadata(&mut envelope, None, None)?;
    interpret(envelope, kind, metadata)
}

pub(super) struct GrpcDecoder {
    buffer: Zeroizing<Vec<u8>>,
    cursor: usize,
}

impl GrpcDecoder {
    fn next(&mut self) -> Result<Option<Decoded>> {
        let available = &self.buffer[self.cursor..];
        let Some(header) = available.get(..5) else {
            return Ok(None);
        };
        if header[0] != 0 {
            return Err(TradeEventError::Compression);
        }
        let length = usize::try_from(u32::from_be_bytes([
            header[1], header[2], header[3], header[4],
        ]))
        .map_err(|_| TradeEventError::Allocation)?;
        let end = 5_usize
            .checked_add(length)
            .ok_or(TradeEventError::Allocation)?;
        let Some(body) = available.get(5..end) else {
            return Ok(None);
        };
        let decoded = grpc_envelope(body)?;
        self.cursor += end;
        Ok(Some(decoded))
    }
}

#[derive(Default)]
struct SseFrame {
    event: Option<SecretText>,
    data: Zeroizing<Vec<u8>>,
    data_present: bool,
    id: Option<SecretText>,
    retry: Option<Duration>,
}

pub(super) struct SseDecoder {
    buffer: Zeroizing<Vec<u8>>,
    cursor: usize,
    first_line: bool,
    skip_lf: bool,
    frame: SseFrame,
}

fn frame_data(frame: SseFrame) -> Result<Option<Decoded>> {
    if !frame.data_present {
        if frame.event.is_some() {
            return Err(malformed("SSE data"));
        }
        return Ok(None);
    }
    let wire::Object(mut envelope) = serde_json::from_slice::<wire::Object<Envelope>>(&frame.data)
        .map_err(|_| malformed("SSE JSON envelope"))?;
    let metadata = metadata(&mut envelope, frame.id, frame.retry)?;
    let Some(event) = frame.event else {
        return Err(malformed_envelope("SSE event", metadata));
    };
    let kind = match event.as_str() {
        "subscribeSuccess" => 0,
        "ping" => 1,
        "authError" => 2,
        "numOfConnExceed" => 3,
        "subscribeExpired" => 4,
        "event" => {
            let Some(kind) = envelope.event_type else {
                return Err(malformed_envelope("eventType", metadata));
            };
            kind
        }
        _ => {
            return Err(TradeEventError::UnknownEvent {
                code: envelope.event_type,
                event: Some(event.into_message()),
                metadata: Some(Box::new(metadata)),
            });
        }
    };
    if event.as_str() != "event" && envelope.event_type.is_some_and(|value| value != kind) {
        return Err(malformed_envelope("SSE eventType", metadata));
    }
    if event.as_str() == "event" && kind != ORDER_EVENT {
        return Err(TradeEventError::UnknownEvent {
            code: Some(kind),
            event: Some(event.into_message()),
            metadata: Some(Box::new(metadata)),
        });
    }
    interpret(envelope, kind, metadata).map(Some)
}

fn heartbeat_comment() -> Decoded {
    Decoded {
        metadata: TradeEventMetadata {
            event_type: None,
            request_id: None,
            timestamp: None,
            subscribe_type: None,
            content_type: None,
            sse_id: None,
            sse_retry: None,
        },
        event: TradeEvent::Heartbeat { payload: None },
    }
}

impl SseDecoder {
    fn next(&mut self) -> Result<Option<Decoded>> {
        loop {
            let available = &self.buffer[self.cursor..];
            if self.skip_lf {
                if available.is_empty() {
                    return Ok(None);
                }
                self.skip_lf = false;
                if available.first() == Some(&b'\n') {
                    self.cursor += 1;
                    continue;
                }
            }
            let Some(index) = available
                .iter()
                .position(|byte| matches!(byte, b'\r' | b'\n'))
            else {
                return Ok(None);
            };
            self.skip_lf = available[index] == b'\r';
            let mut line =
                std::str::from_utf8(&available[..index]).map_err(|_| malformed("SSE UTF-8"))?;
            self.cursor += index + 1;
            if self.first_line {
                self.first_line = false;
                line = line.strip_prefix('\u{feff}').unwrap_or(line);
            }
            if line.is_empty() {
                if let Some(decoded) = frame_data(std::mem::take(&mut self.frame))? {
                    return Ok(Some(decoded));
                }
                continue;
            }
            if let Some(comment) = line.strip_prefix(':') {
                if comment.trim() == "heartbeat" {
                    return Ok(Some(heartbeat_comment()));
                }
                continue;
            }
            let (name, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match name {
                "event" => once(
                    &mut self.frame.event,
                    SecretText::new(value.to_owned()),
                    "SSE event",
                )?,
                "id" if !value.contains('\0') => {
                    once(
                        &mut self.frame.id,
                        SecretText::new(value.to_owned()),
                        "SSE id",
                    )?;
                }
                "data" => {
                    if self.frame.data_present {
                        append(&mut self.frame.data, b"\n")?;
                    }
                    append(&mut self.frame.data, value.as_bytes())?;
                    self.frame.data_present = true;
                }
                "retry" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                    let millis = value.parse::<u64>().map_err(|_| malformed("SSE retry"))?;
                    once(
                        &mut self.frame.retry,
                        Duration::from_millis(millis),
                        "SSE retry",
                    )?;
                }
                // Standard SSE processing ignores extension fields and invalid
                // id/retry forms; it does not infer any reconnect behavior.
                _ => {}
            }
        }
    }
}

pub(super) enum Parser {
    Grpc(GrpcDecoder),
    Sse(SseDecoder),
}

impl Parser {
    pub(super) fn new(channel: TradeEventChannel) -> Self {
        match channel {
            TradeEventChannel::Grpc => Self::Grpc(GrpcDecoder {
                buffer: Zeroizing::new(Vec::new()),
                cursor: 0,
            }),
            TradeEventChannel::Sse => Self::Sse(SseDecoder {
                buffer: Zeroizing::new(Vec::new()),
                cursor: 0,
                first_line: true,
                skip_lf: false,
                frame: SseFrame::default(),
            }),
        }
    }
    pub(super) fn push(&mut self, bytes: &[u8]) -> Result<()> {
        let (buffer, cursor) = match self {
            Self::Grpc(decoder) => (&mut decoder.buffer, &mut decoder.cursor),
            Self::Sse(decoder) => (&mut decoder.buffer, &mut decoder.cursor),
        };
        if *cursor != 0 {
            buffer.drain(..*cursor);
            *cursor = 0;
        }
        append(buffer, bytes)
    }
    pub(super) fn next(&mut self) -> Result<Option<Decoded>> {
        match self {
            Self::Grpc(decoder) => decoder.next(),
            Self::Sse(decoder) => decoder.next(),
        }
    }
    pub(super) fn end(&self) -> Result<()> {
        match self {
            Self::Grpc(decoder) if decoder.cursor != decoder.buffer.len() => {
                Err(malformed("truncated gRPC message"))
            }
            Self::Sse(decoder)
                if decoder.cursor != decoder.buffer.len()
                    || decoder.frame.data_present
                    || decoder.frame.event.is_some() =>
            {
                Err(malformed("truncated SSE frame"))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUCCESS: &[u8] =
        b"event: subscribeSuccess\rdata: {\"subscribeType\":1,\"payload\":\"100\"}\r\r";

    #[test]
    fn bare_cr_dispatches_immediately_and_split_crlf_does_not_duplicate_frames() {
        let mut parser = Parser::new(TradeEventChannel::Sse);
        parser.push(SUCCESS).expect("fixture bytes");
        assert!(
            matches!(parser.next().expect("fixture frame").expect("bare CR must dispatch").event,TradeEvent::SubscriptionAccepted{duration:Some(duration)} if duration==Duration::from_millis(100))
        );
        assert!(parser.next().expect("fixture queue").is_none());
        parser.end().expect("complete bare-CR frame at EOF");

        let mut parser = Parser::new(TradeEventChannel::Sse);
        parser.push(b"event: ping\r").expect("fixture bytes");
        assert!(parser.next().expect("fixture partial").is_none());
        parser
            .push(b"\ndata: {\"subscribeType\":1}\r")
            .expect("fixture bytes");
        assert!(parser.next().expect("fixture partial").is_none());
        parser.push(b"\n\r").expect("fixture bytes");
        assert!(matches!(
            parser
                .next()
                .expect("fixture frame")
                .expect("CR dispatch")
                .event,
            TradeEvent::Heartbeat { .. }
        ));
        parser.push(b"\n").expect("fixture bytes");
        assert!(parser.next().expect("trailing LF ignored").is_none());
        parser.end().expect("complete split CRLF frame");
    }

    #[test]
    fn positional_arrays_and_malformed_sensitive_payloads_do_not_become_business_evidence() {
        let inputs:[(&[u8],&str);4]=[
            (b"event: ping\ndata: [1,1,null,\"secret\",null,null]\n\n","SSE JSON envelope"),
            (b"event: event\ndata: {\"eventType\":1024,\"subscribeType\":1,\"contentType\":\"application/json\",\"payload\":\"[]\",\"requestId\":\"r\",\"timestamp\":123}\n\n","order payload"),
            (b"event: event\ndata: {\"payload\":\"synthetic-sensitive-body\",\"payload\":\"duplicate\"}\n\n","SSE JSON envelope"),
            (b"event: event\ndata: {\"eventType\":1024,\"subscribeType\":1,\"contentType\":\"application/json\",\"payload\":\"synthetic-sensitive-body\",\"requestId\":\"bad id\",\"timestamp\":123}\n\n","requestId"),
        ];
        for (bytes, expected) in inputs {
            let mut parser = Parser::new(TradeEventChannel::Sse);
            parser.push(bytes).expect("fixture bytes");
            let Err(error) = parser.next() else {
                panic!("malformed record accepted");
            };
            assert!(matches!(&error,TradeEventError::Malformed{field,..} if *field==expected));
            if expected == "requestId" {
                let TradeEventError::Malformed {
                    metadata: Some(metadata),
                    ..
                } = &error
                else {
                    panic!("valid envelope evidence was discarded");
                };
                assert!(metadata.request_id.is_none());
                assert_eq!(metadata.timestamp.map(Timestamp::as_millisecond), Some(123));
                assert_eq!(metadata.subscribe_type, Some(1));
            }
            assert!(!format!("{error:?}").contains("synthetic-sensitive-body"));
        }
        let mut parser = Parser::new(TradeEventChannel::Sse);
        parser.push(b"event: synthetic-sensitive-unknown\ndata: {\"eventType\":5000,\"payload\":\"synthetic-sensitive-body\"}\n\n").expect("fixture bytes");
        let Err(error) = parser.next() else {
            panic!("unknown record accepted");
        };
        assert!(
            matches!(&error,TradeEventError::UnknownEvent{code:Some(5000),event:Some(name),..} if name.expose_sensitive_text()=="synthetic-sensitive-unknown")
        );
        assert!(!format!("{error:?}").contains("synthetic-sensitive"));
    }
}
