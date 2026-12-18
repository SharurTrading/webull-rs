// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Shared exact JSON financial-value decoding. No product-specific wire shape
//! is represented at this boundary.

use std::{
    fmt,
    io::{self, Write},
};

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};

use crate::{Decimal, DecodeFailure, Error};
use zeroize::Zeroizing;

/// A compact request buffer that never reallocates live plaintext. When the
/// capacity must grow, release the previous allocation through its zeroizing
/// owner only after the replacement has been populated.
struct RequestBuffer(Zeroizing<Vec<u8>>);

impl Write for RequestBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let required = self
            .0
            .len()
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("request size overflow"))?;
        if required > self.0.capacity() {
            let capacity = required.max(self.0.capacity().saturating_mul(2));
            let mut replacement = Zeroizing::new(Vec::new());
            replacement
                .try_reserve_exact(capacity)
                .map_err(|_| io::Error::other("request allocation failed"))?;
            replacement.extend_from_slice(&self.0);
            self.0 = replacement;
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn encode<T: Serialize + ?Sized>(
    operation: &'static str,
    value: &T,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let mut writer = RequestBuffer(Zeroizing::new(Vec::new()));
    serde_json::to_writer(&mut writer, value).map_err(|_| Error::Encode { operation })?;
    Ok(writer.0)
}

#[derive(Deserialize)]
#[serde(transparent)]
pub(crate) struct ExactDecimal(#[serde(deserialize_with = "decimal")] pub(crate) Decimal);

/// Requires a JSON object at a wire-model boundary. Serde's ordinary struct
/// deserializer also accepts positional sequences; provider JSON references
/// describe named object members instead.
pub(crate) struct Object<T>(pub(crate) T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object with named members")
            }
            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

/// A documented JSON array whose elements must each be a named object. Decode
/// directly into the final vector, preserving source order and empty arrays.
struct ObjectRows<T>(Vec<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for ObjectRows<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RowsVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for RowsVisitor<T> {
            type Value = ObjectRows<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON array of named objects")
            }

            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
                let mut rows = Vec::new();
                while let Some(Object(row)) = seq.next_element::<Object<T>>()? {
                    rows.push(row);
                }
                Ok(ObjectRows(rows))
            }
        }
        deserializer.deserialize_seq(RowsVisitor(std::marker::PhantomData))
    }
}

pub(crate) fn objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    ObjectRows::<T>::deserialize(deserializer).map(|ObjectRows(rows)| rows)
}

pub(crate) fn optional_objects<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Vec<T>>, D::Error> {
    Option::<ObjectRows<T>>::deserialize(deserializer).map(|rows| rows.map(|ObjectRows(rows)| rows))
}

pub(crate) fn decode_object<'de, T: Deserialize<'de>>(
    operation: &'static str,
    body: &'de [u8],
) -> Result<T, Error> {
    decode::<Object<T>>(operation, body).map(|Object(value)| value)
}

pub(crate) fn decode_objects<'de, T: Deserialize<'de>>(
    operation: &'static str,
    body: &'de [u8],
) -> Result<Vec<T>, Error> {
    decode::<ObjectRows<T>>(operation, body).map(|ObjectRows(rows)| rows)
}

struct DecimalVisitor;
impl Visitor<'_> for DecimalVisitor {
    type Value = Decimal;
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a representable decimal encoded as a JSON string")
    }
    fn visit_str<E: de::Error>(self, value: &str) -> Result<Decimal, E> {
        Decimal::from_str_exact(value).map_err(|_| E::custom("invalid exact decimal"))
    }
}

pub(crate) fn decimal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
    deserializer.deserialize_str(DecimalVisitor)
}

pub(crate) fn optional_decimal<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Decimal>, D::Error> {
    Option::<ExactDecimal>::deserialize(deserializer).map(|value| value.map(|parsed| parsed.0))
}

/// Exact text parser for provider fields that permit scientific notation.
/// Combine a checked decimal mantissa with its base-ten exponent without
/// passing through a floating-point or rounding parser.
pub(crate) fn parse_scientific_decimal(value: &str) -> Option<Decimal> {
    let Some((base, exponent)) = value.split_once(['E', 'e']) else {
        return Decimal::from_str_exact(value).ok();
    };
    let base = Decimal::from_str_exact(base).ok()?;
    let exponent: i32 = exponent.parse().ok()?;
    let scale = i32::try_from(base.scale()).ok()?.checked_sub(exponent)?;
    let mut mantissa = base.mantissa();
    if scale < 0 {
        if mantissa != 0 {
            mantissa = mantissa.checked_mul(10_i128.checked_pow(scale.unsigned_abs())?)?;
        }
        Decimal::try_from_i128_with_scale(mantissa, 0).ok()
    } else {
        let mut scale = u32::try_from(scale).ok()?;
        // Remove only redundant trailing zeros when the declared scale exceeds
        // Decimal's range; never discard significant digits.
        while scale > Decimal::MAX_SCALE && mantissa != 0 {
            if mantissa % 10 != 0 {
                return None;
            }
            mantissa /= 10;
            scale -= 1;
        }
        if mantissa == 0 && scale > Decimal::MAX_SCALE {
            scale = Decimal::MAX_SCALE;
        }
        Decimal::try_from_i128_with_scale(mantissa, scale).ok()
    }
}

pub(crate) fn scientific_decimal<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Decimal, D::Error> {
    struct ScientificText;
    impl Visitor<'_> for ScientificText {
        type Value = Decimal;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("exact decimal text, optionally including an exponent")
        }
        fn visit_str<E: de::Error>(self, value: &str) -> Result<Decimal, E> {
            parse_scientific_decimal(value).ok_or_else(|| E::custom("invalid exact decimal"))
        }
    }
    deserializer.deserialize_str(ScientificText)
}

#[derive(Deserialize)]
#[serde(transparent)]
struct ScientificDecimal(#[serde(deserialize_with = "scientific_decimal")] Decimal);

pub(crate) fn optional_scientific_decimal<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Decimal>, D::Error> {
    Option::<ScientificDecimal>::deserialize(deserializer)
        .map(|value| value.map(|decoded| decoded.0))
}

pub(crate) fn decode<'de, T: Deserialize<'de>>(
    operation: &'static str,
    body: &'de [u8],
) -> Result<T, Error> {
    serde_json::from_slice(body).map_err(|error| Error::Decode {
        operation,
        failure: if error.is_data() {
            DecodeFailure::UnexpectedShape
        } else {
            DecodeFailure::Json
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_wire_accepts_only_exact_text() {
        let ExactDecimal(value) =
            serde_json::from_str::<ExactDecimal>(r#""-123.01234567890123456789""#)
                .unwrap_or_else(|error| panic!("exact fixture: {error}"));
        assert_eq!(value.to_string(), "-123.01234567890123456789");
        for invalid in [
            "123",
            "1.25",
            "null",
            r#""0.123456789012345678901234567891""#,
            r#""79228162514264337593543950336""#,
        ] {
            assert!(serde_json::from_str::<ExactDecimal>(invalid).is_err());
        }
    }

    #[test]
    fn documented_scientific_decimal_text_is_exact() {
        let ScientificDecimal(value) =
            serde_json::from_str::<ScientificDecimal>(r#""3.0558743194E8""#)
                .expect("documented withdrawable balance");
        assert_eq!(
            value,
            Decimal::from_str_exact("305587431.94").expect("exact text")
        );
        for invalid in ["1e-29", "1e99", "1.123456789012345678901234567891e1"] {
            assert!(parse_scientific_decimal(invalid).is_none());
        }
        assert!(serde_json::from_str::<ScientificDecimal>("3.0558743194E8").is_err());
    }

    #[test]
    fn compact_encoding_preserves_exact_bytes_across_buffer_growth() {
        let body = serde_json::json!({"a": "long value with non-ASCII Ω and escaped \"quotes\"", "b": false});
        let encoded =
            encode("fixture", &body).unwrap_or_else(|error| panic!("fixture encoding: {error}"));
        let expected =
            serde_json::to_vec(&body).unwrap_or_else(|error| panic!("fixture comparison: {error}"));
        assert_eq!(&*encoded, &expected);
    }
}
