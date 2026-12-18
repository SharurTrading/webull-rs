// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Decodes the common regional references' length-delimited protobuf fields without
//! converting financial strings through binary floating point.

use std::{collections::BTreeMap, fmt};

use serde::{
    Deserialize, Deserializer,
    de::{self, Visitor},
};

use crate::{
    Decimal, Timestamp, VenueMessage,
    market_data::{BrokerId, InstrumentId, MarketParticipantId, StockSymbol},
};

use super::{
    connection::MarketStreamError,
    event::{
        BookBroker, BookLevel, BookOrder, MarketStreamEvent, MarketStreamNotice, StreamBasic,
        StreamQuote, StreamSnapshot, StreamTick,
    },
};

struct Fields<'a>(BTreeMap<u32, Vec<Option<&'a [u8]>>>);

type Result<T> = std::result::Result<T, MarketStreamError>;

impl<'a> Fields<'a> {
    fn parse(mut input: &'a [u8]) -> Result<Self> {
        let mut fields = BTreeMap::<u32, Vec<Option<&[u8]>>>::new();
        while !input.is_empty() {
            let key = varint(&mut input)?;
            let tag = u32::try_from(key >> 3).map_err(|_| malformed("protobuf tag"))?;
            if tag == 0 || tag > 0x1fff_ffff {
                return Err(malformed("protobuf tag"));
            }
            let value = match key & 7 {
                0 => {
                    varint(&mut input)?;
                    None
                }
                1 => {
                    take(&mut input, 8)?;
                    None
                }
                2 => {
                    let len = usize::try_from(varint(&mut input)?)
                        .map_err(|_| malformed("protobuf length"))?;
                    Some(take(&mut input, len)?)
                }
                5 => {
                    take(&mut input, 4)?;
                    None
                }
                _ => return Err(malformed("protobuf wire type")),
            };
            fields.entry(tag).or_default().push(value);
        }
        Ok(Self(fields))
    }

    fn one(&self, tag: u32, name: &'static str) -> Result<Option<&'a [u8]>> {
        match self.0.get(&tag).map(Vec::as_slice) {
            None => Ok(None),
            Some([Some(value)]) => Ok(Some(value)),
            Some(_) => Err(malformed(name)),
        }
    }

    fn string(&self, tag: u32, name: &'static str) -> Result<Option<&'a str>> {
        self.one(tag, name)?
            .map(|value| std::str::from_utf8(value).map_err(|_| malformed(name)))
            .transpose()
            .map(|value| value.filter(|text| !text.is_empty()))
    }

    fn required(&self, tag: u32, name: &'static str) -> Result<&'a str> {
        self.string(tag, name)?.ok_or_else(|| malformed(name))
    }

    fn owned(&self, tag: u32, name: &'static str) -> Result<Option<String>> {
        Ok(self.string(tag, name)?.map(str::to_owned))
    }

    fn decimal(&self, tag: u32, name: &'static str) -> Result<Option<Decimal>> {
        self.string(tag, name)?
            .map(|value| Decimal::from_str_exact(value).map_err(|_| malformed(name)))
            .transpose()
    }

    fn timestamp(&self, tag: u32, name: &'static str) -> Result<Option<Timestamp>> {
        self.string(tag, name)?
            .map(|value| {
                let milliseconds = value.parse::<i64>().map_err(|_| malformed(name))?;
                Timestamp::from_millisecond(milliseconds).map_err(|_| malformed(name))
            })
            .transpose()
    }

    fn nested(&self, tag: u32, name: &'static str) -> Result<Self> {
        Self::parse(self.one(tag, name)?.ok_or_else(|| malformed(name))?)
    }

    fn repeated<T>(&self, tag: u32, decoder: impl Fn(&Self) -> Result<T>) -> Result<Vec<T>> {
        self.0
            .get(&tag)
            .into_iter()
            .flatten()
            .map(|bytes| {
                let bytes = bytes.ok_or_else(|| malformed("repeated protobuf message"))?;
                Self::parse(bytes).and_then(|fields| decoder(&fields))
            })
            .collect()
    }
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (head, rest) = input
        .split_at_checked(len)
        .ok_or_else(|| malformed("truncated protobuf field"))?;
    *input = rest;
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

fn malformed(field: &'static str) -> MarketStreamError {
    MarketStreamError::MalformedPayload { field }
}

fn basic(fields: &Fields<'_>) -> Result<StreamBasic> {
    let fields = fields.nested(1, "basic")?;
    Ok(StreamBasic {
        symbol: StockSymbol::new(fields.required(1, "symbol")?).map_err(|_| malformed("symbol"))?,
        instrument_id: InstrumentId::new(fields.required(2, "instrument_id")?)
            .map_err(|_| malformed("instrument_id"))?,
        timestamp: fields
            .timestamp(3, "timestamp")?
            .ok_or_else(|| malformed("timestamp"))?,
        trading_session: fields.owned(4, "trading_session")?,
    })
}

fn order(fields: &Fields<'_>) -> Result<BookOrder> {
    Ok(BookOrder {
        mpid: fields
            .string(1, "mpid")?
            .map(|value| MarketParticipantId::new(value).map_err(|_| malformed("mpid")))
            .transpose()?,
        size: fields.decimal(2, "order size")?,
    })
}
fn broker(fields: &Fields<'_>) -> Result<BookBroker> {
    Ok(BookBroker {
        // Both quote schemas describe the broker attribution by ID. The
        // streaming protobuf calls the string `bid`; it is not a price.
        bid: fields
            .string(1, "broker bid")?
            .map(|value| BrokerId::new(value).map_err(|_| malformed("broker bid")))
            .transpose()?,
        name: fields.owned(2, "broker name")?,
    })
}
fn level(fields: &Fields<'_>) -> Result<BookLevel> {
    Ok(BookLevel {
        price: fields.decimal(1, "level price")?,
        size: fields.decimal(2, "level size")?,
        orders: fields.repeated(3, order)?,
        brokers: fields.repeated(4, broker)?,
    })
}

fn quote(fields: &Fields<'_>) -> Result<MarketStreamEvent> {
    Ok(MarketStreamEvent::Quote(StreamQuote {
        basic: basic(fields)?,
        asks: fields.repeated(2, level)?,
        bids: fields.repeated(3, level)?,
    }))
}
fn tick(fields: &Fields<'_>) -> Result<MarketStreamEvent> {
    Ok(MarketStreamEvent::Tick(StreamTick {
        basic: basic(fields)?,
        time: fields.owned(2, "time")?,
        price: fields.decimal(3, "price")?,
        volume: fields.decimal(4, "volume")?,
        side: fields.owned(5, "side")?,
    }))
}
fn snapshot(f: &Fields<'_>) -> Result<MarketStreamEvent> {
    Ok(MarketStreamEvent::Snapshot(Box::new(StreamSnapshot {
        basic: basic(f)?,
        trade_time: f.timestamp(2, "trade_time")?,
        price: f.decimal(3, "price")?,
        open: f.decimal(4, "open")?,
        high: f.decimal(5, "high")?,
        low: f.decimal(6, "low")?,
        pre_close: f.decimal(7, "pre_close")?,
        volume: f.decimal(8, "volume")?,
        change: f.decimal(9, "change")?,
        change_ratio: f.decimal(10, "change_ratio")?,
        ext_trade_time: f.timestamp(11, "ext_trade_time")?,
        ext_price: f.decimal(12, "ext_price")?,
        ext_high: f.decimal(13, "ext_high")?,
        ext_low: f.decimal(14, "ext_low")?,
        ext_volume: f.decimal(15, "ext_volume")?,
        ext_change: f.decimal(16, "ext_change")?,
        ext_change_ratio: f.decimal(17, "ext_change_ratio")?,
        ovn_trade_time: f.timestamp(18, "ovn_trade_time")?,
        ovn_price: f.decimal(19, "ovn_price")?,
        ovn_high: f.decimal(20, "ovn_high")?,
        ovn_low: f.decimal(21, "ovn_low")?,
        ovn_volume: f.decimal(22, "ovn_volume")?,
        ovn_change: f.decimal(23, "ovn_change")?,
        ovn_change_ratio: f.decimal(24, "ovn_change_ratio")?,
    })))
}

/// Deserialize untrusted notice text directly into a redacted, zeroizing
/// owner, including partially decoded or subsequently rejected records.
struct NoticeText(VenueMessage);

impl<'de> Deserialize<'de> for NoticeText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct NoticeTextVisitor;
        impl Visitor<'_> for NoticeTextVisitor {
            type Value = NoticeText;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("notice text")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<Self::Value, E> {
                Ok(NoticeText(VenueMessage::new(value.to_owned())))
            }

            fn visit_string<E: de::Error>(
                self,
                value: String,
            ) -> std::result::Result<Self::Value, E> {
                Ok(NoticeText(VenueMessage::new(value)))
            }
        }
        deserializer.deserialize_str(NoticeTextVisitor)
    }
}

#[derive(Deserialize)]
struct NoticeWire {
    #[serde(rename = "type")]
    kind: NoticeText,
    rtt: Option<u64>,
    drop: Option<u64>,
    sent: Option<u64>,
    content: Option<NoticeText>,
}

fn notice(payload: &[u8]) -> Result<MarketStreamEvent> {
    let crate::core::wire::Object(wire): crate::core::wire::Object<NoticeWire> =
        serde_json::from_slice(payload).map_err(|_| malformed("notice"))?;
    let notice = match wire.kind.0.expose_sensitive_text() {
        "" => return Err(malformed("notice type")),
        "status" | "1001" => MarketStreamNotice::Status {
            rtt: wire.rtt.ok_or_else(|| malformed("notice rtt"))?,
            dropped: wire.drop.ok_or_else(|| malformed("notice drop"))?,
            sent: wire.sent.ok_or_else(|| malformed("notice sent"))?,
        },
        _ => MarketStreamNotice::Other {
            kind: wire.kind.0,
            content: wire.content.map(|text| text.0),
        },
    };
    Ok(MarketStreamEvent::Notice(notice))
}

pub(super) fn decode(topic: &str, payload: &[u8]) -> Result<MarketStreamEvent> {
    match topic {
        "quote" => quote(&Fields::parse(payload)?),
        "snapshot" => snapshot(&Fields::parse(payload)?),
        "tick" => tick(&Fields::parse(payload)?),
        "notice" => notice(payload),
        "echo" if payload.is_empty() => Ok(MarketStreamEvent::Echo),
        "echo" => Err(malformed("echo payload")),
        _ => Err(MarketStreamError::UnknownTopic),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(tag: u8, value: &[u8]) -> Vec<u8> {
        let length =
            u8::try_from(value.len()).unwrap_or_else(|error| panic!("fixture field: {error}"));
        assert!(length < 128);
        let mut field = vec![tag * 8 + 2, length];
        field.extend_from_slice(value);
        field
    }

    fn identified() -> Vec<u8> {
        let mut basic = field(1, b"AAPL");
        basic.extend(field(2, b"123456"));
        basic.extend(field(3, b"1640688000000"));
        field(1, &basic)
    }

    #[test]
    fn known_wrong_wire_type_is_not_treated_as_optional_absence() {
        let mut data = identified();
        data.extend_from_slice(&[0x18, 0]); // tick price as varint instead of text
        assert!(matches!(
            decode("tick", &data),
            Err(MarketStreamError::MalformedPayload { field: "price" })
        ));
    }

    #[test]
    fn duplicate_fields_and_missing_identity_are_rejected() {
        let mut data = identified();
        data.extend(field(3, b"100"));
        data.extend(field(3, b"101"));
        assert!(matches!(
            decode("tick", &data),
            Err(MarketStreamError::MalformedPayload { field: "price" })
        ));
        assert!(matches!(
            decode("snapshot", &[]),
            Err(MarketStreamError::MalformedPayload { field: "basic" })
        ));
    }

    #[test]
    fn order_book_broker_and_participant_ids_are_opaque_and_validated() {
        let mut level = field(1, b"101.25");
        let mut order = field(1, b"000MPID");
        order.extend(field(2, b"2.5"));
        level.extend(field(3, &order));
        let mut broker = field(1, b"000BKR");
        broker.extend(field(2, b"Fixture broker"));
        level.extend(field(4, &broker));
        let mut quote = identified();
        quote.extend(field(2, &level));
        let MarketStreamEvent::Quote(quote) =
            decode("quote", &quote).unwrap_or_else(|error| panic!("fixture quote: {error}"))
        else {
            panic!("fixture must be a quote")
        };
        assert_eq!(
            quote.asks[0].orders[0]
                .mpid
                .as_ref()
                .map(MarketParticipantId::as_str),
            Some("000MPID")
        );
        assert_eq!(
            quote.asks[0].brokers[0].bid.as_ref().map(BrokerId::as_str),
            Some("000BKR")
        );

        let mut quote = identified();
        quote.extend(field(2, &field(3, &field(1, b"not an identity"))));
        assert!(matches!(
            decode("quote", &quote),
            Err(MarketStreamError::MalformedPayload { field: "mpid" })
        ));
        let mut quote = identified();
        quote.extend(field(2, &field(4, &field(1, b"not an identity"))));
        assert!(matches!(
            decode("quote", &quote),
            Err(MarketStreamError::MalformedPayload {
                field: "broker bid"
            })
        ));
    }

    #[test]
    fn notice_drop_counter_is_preserved_and_provider_text_is_redacted() {
        let notice = decode(
            "notice",
            br#"{"type":"status","rtt":100,"drop":2,"sent":3}"#,
        )
        .unwrap_or_else(|error| panic!("fixture notice: {error}"));
        assert!(matches!(
            notice,
            MarketStreamEvent::Notice(MarketStreamNotice::Status {
                rtt: 100,
                dropped: 2,
                sent: 3
            })
        ));
        let notice = decode(
            "notice",
            br#"{"type":"1002","content":"synthetic sensitive text"}"#,
        )
        .unwrap_or_else(|error| panic!("fixture notice: {error}"));
        assert!(!format!("{notice:?}").contains("synthetic sensitive text"));
    }

    #[test]
    fn malformed_duplicate_and_unknown_notices_never_format_untrusted_text() {
        assert!(matches!(
            decode("notice", br#"["status",100,0,0,null]"#),
            Err(MarketStreamError::MalformedPayload { field: "notice" })
        ));
        let unknown = decode(
            "notice",
            br#"{"type":"sensitive \u006bind","content":"sensitive \u0063ontent"}"#,
        )
        .unwrap_or_else(|error| panic!("fixture notice: {error}"));
        let formatted = format!("{unknown:?}");
        assert!(!formatted.contains("sensitive kind"));
        assert!(!formatted.contains("sensitive content"));
        let MarketStreamEvent::Notice(MarketStreamNotice::Other {
            kind,
            content: Some(content),
        }) = unknown
        else {
            panic!("fixture must preserve unknown notice");
        };
        assert_eq!(kind.expose_sensitive_text(), "sensitive kind");
        assert_eq!(content.expose_sensitive_text(), "sensitive content");

        for payload in [
            br#"{"type":"status","content":"sensitive content","rtt":1,"sent":2}"#.as_slice(),
            br#"{"type":"sensitive kind","type":"status","content":"sensitive content"}"#.as_slice(),
            br#"{"type":"sensitive kind","content":"sensitive content","content":"duplicate content"}"#.as_slice(),
            br#"{"type":"sensitive kind","content":"sensitive content","rtt":{}}"#.as_slice(),
            br#"{"type":"sensitive kind","content":"sensitive content""#.as_slice(),
            br#"{"type":"","content":"sensitive content"}"#.as_slice(),
        ] {
            let error = decode("notice", payload).expect_err("malformed notice must be reported");
            assert!(matches!(error, MarketStreamError::MalformedPayload { .. }));
            assert!(!format!("{error:?} {error}").contains("sensitive"));
            assert!(!format!("{error:?} {error}").contains("duplicate content"));
        }
    }
}
