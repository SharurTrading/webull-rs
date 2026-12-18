// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! MQTT 3.1.1 framing. Webull manages subscriptions over signed HTTP; the
//! MQTT channel handles connection, PUBLISH delivery and protocol controls.

use zeroize::Zeroizing;

use super::{buffer, connection::MarketStreamError};

const MAX_REMAINING_LENGTH: usize = 268_435_455;

pub(super) const KEEP_ALIVE_SECONDS: u16 = 60;

pub(super) struct Packet {
    pub(super) header: u8,
    pub(super) body: Zeroizing<Vec<u8>>,
}

pub(super) struct Decoder {
    buffer: Zeroizing<Vec<u8>>,
    cursor: usize,
}

impl Decoder {
    pub(super) fn new() -> Self {
        Self {
            buffer: Zeroizing::new(Vec::new()),
            cursor: 0,
        }
    }

    pub(super) fn append(&mut self, data: &[u8]) -> Result<(), MarketStreamError> {
        if self.cursor != 0 {
            self.buffer.drain(..self.cursor);
            self.cursor = 0;
        }
        buffer::append(&mut self.buffer, data)
    }

    pub(super) fn next(&mut self) -> Result<Option<Packet>, MarketStreamError> {
        let available = &self.buffer[self.cursor..];
        let Some(&header) = available.first() else {
            return Ok(None);
        };
        let mut remaining = 0_usize;
        for idx in 0..4 {
            let Some(&byte) = available.get(idx + 1) else {
                return Ok(None);
            };
            remaining |= usize::from(byte & 0x7f) << (idx * 7);
            if byte & 0x80 == 0 {
                if idx > 0 && byte == 0 {
                    return Err(MarketStreamError::MalformedMqtt);
                }
                let start = idx + 2;
                let end = start + remaining;
                let Some(body) = available.get(start..end) else {
                    return Ok(None);
                };
                let mut owned = Zeroizing::new(Vec::new());
                owned
                    .try_reserve_exact(body.len())
                    .map_err(|_| MarketStreamError::Allocation)?;
                owned.extend_from_slice(body);
                self.cursor += end;
                return Ok(Some(Packet {
                    header,
                    body: owned,
                }));
            }
        }
        Err(MarketStreamError::MalformedMqtt)
    }
}

fn put_length(mut length: usize, packet: &mut Vec<u8>) -> Result<(), MarketStreamError> {
    if length > MAX_REMAINING_LENGTH {
        return Err(MarketStreamError::MalformedMqtt);
    }
    loop {
        let mut digit = u8::try_from(length % 128).map_err(|_| MarketStreamError::MalformedMqtt)?;
        length /= 128;
        if length > 0 {
            digit |= 0x80;
        }
        packet.push(digit);
        if length == 0 {
            break;
        }
    }
    Ok(())
}

fn mqtt_string(data: &[u8], output: &mut Vec<u8>) -> Result<(), MarketStreamError> {
    let length = u16::try_from(data.len()).map_err(|_| MarketStreamError::MalformedMqtt)?;
    output.extend_from_slice(&length.to_be_bytes());
    output.extend_from_slice(data);
    Ok(())
}

pub(super) fn connect(
    session: &str,
    app_key: &str,
) -> Result<Zeroizing<Vec<u8>>, MarketStreamError> {
    if session.len() > usize::from(u16::MAX) || app_key.len() > usize::from(u16::MAX) {
        return Err(MarketStreamError::MalformedMqtt);
    }
    let remaining = 10 + 2 + session.len() + 2 + app_key.len() + 2 + 1;
    let mut output = Zeroizing::new(Vec::new());
    output
        .try_reserve_exact(remaining + 5)
        .map_err(|_| MarketStreamError::Allocation)?;
    output.push(0x10);
    put_length(remaining, &mut output)?;
    // MQTT protocol level 4, clean session, username and password present;
    // Webull documents that any password value is accepted.
    output.extend_from_slice(&[0, 4, b'M', b'Q', b'T', b'T', 4, 0xc2]);
    output.extend_from_slice(&KEEP_ALIVE_SECONDS.to_be_bytes());
    mqtt_string(session.as_bytes(), &mut output)?;
    mqtt_string(app_key.as_bytes(), &mut output)?;
    mqtt_string(b"0", &mut output)?;
    Ok(output)
}

pub(super) fn connack(packet: &Packet) -> Result<(), MarketStreamError> {
    if packet.header != 0x20 || packet.body.len() != 2 || packet.body[0] != 0 {
        return Err(MarketStreamError::MalformedMqtt);
    }
    if packet.body[1] == 0 {
        Ok(())
    } else {
        Err(MarketStreamError::ConnectionRejected {
            code: packet.body[1],
            retry_after: (packet.body[1] == 105).then_some(std::time::Duration::from_secs(60)),
        })
    }
}

pub(super) struct Publish<'a> {
    pub(super) topic: &'a str,
    pub(super) payload: &'a [u8],
    pub(super) qos: u8,
    pub(super) dup: bool,
    pub(super) retained: bool,
    pub(super) id: Option<u16>,
}

pub(super) fn publish(packet: &Packet) -> Result<Publish<'_>, MarketStreamError> {
    let qos = (packet.header >> 1) & 3;
    let dup = packet.header & 8 != 0;
    if qos == 3 || (qos == 0 && dup) {
        return Err(MarketStreamError::MalformedMqtt);
    }
    let (topic_size, rest) = packet
        .body
        .split_at_checked(2)
        .ok_or(MarketStreamError::MalformedMqtt)?;
    let topic_size = usize::from(u16::from_be_bytes([topic_size[0], topic_size[1]]));
    let (topic, rest) = rest
        .split_at_checked(topic_size)
        .ok_or(MarketStreamError::MalformedMqtt)?;
    let topic = std::str::from_utf8(topic).map_err(|_| MarketStreamError::MalformedMqtt)?;
    if topic.is_empty() || topic.contains(['\0', '#', '+']) {
        return Err(MarketStreamError::MalformedMqtt);
    }
    let (id, payload) = if qos > 0 {
        let (id, payload) = rest
            .split_at_checked(2)
            .ok_or(MarketStreamError::MalformedMqtt)?;
        let id = u16::from_be_bytes([id[0], id[1]]);
        if id == 0 {
            return Err(MarketStreamError::MalformedMqtt);
        }
        (Some(id), payload)
    } else {
        (None, rest)
    };
    Ok(Publish {
        topic,
        payload,
        qos,
        dup,
        retained: packet.header & 1 != 0,
        id,
    })
}

pub(super) fn id(packet: &Packet) -> Result<u16, MarketStreamError> {
    let bytes: [u8; 2] = packet
        .body
        .as_slice()
        .try_into()
        .map_err(|_| MarketStreamError::MalformedMqtt)?;
    let id = u16::from_be_bytes(bytes);
    if id == 0 {
        return Err(MarketStreamError::MalformedMqtt);
    }
    Ok(id)
}

pub(super) fn ack(header: u8, id: u16) -> [u8; 4] {
    let bytes = id.to_be_bytes();
    [header, 2, bytes[0], bytes[1]]
}
