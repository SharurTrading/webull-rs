// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Validated order identities and financial request values.

use std::fmt;

use serde::{Deserialize, Serialize, Serializer};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

use crate::Decimal;

/// Invalid order request data, refused before transport admission.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum OrderRequestError {
    /// A client order identity was empty, too long, or used unsupported characters.
    #[error("client_order_id must be 1–32 ASCII letters, digits, hyphens, or underscores")]
    ClientOrderId,
    /// A provider order identity was empty or contained nondisplay characters.
    #[error("invalid provider order identity")]
    OrderId,
    /// A provider combination identity was empty or contained nondisplay characters.
    #[error("invalid provider combination order identity")]
    ComboOrderId,
    /// A provider execution identity was empty or contained nondisplay characters.
    #[error("invalid provider trade identity")]
    TradeId,
    /// An execution report identity was empty or contained nondisplay characters.
    #[error("invalid order execution identity")]
    ExecutionId,
    /// An execution filter has a reversed range or a year outside four digits.
    #[error("order execution dates must be ordered and use four-digit years")]
    ExecutionDates,
    /// A continuation key was empty or contained nondisplay characters.
    #[error("invalid order pagination key")]
    PaginationKey,
    /// Order price must be positive.
    #[error("order price must be positive")]
    Price,
    /// Order quantity must be positive.
    #[error("order quantity must be positive")]
    Quantity,
    /// Order cash amount must be positive.
    #[error("order cash amount must be positive")]
    CashAmount,
    /// A replacement request did not specify a change.
    #[error("replacement request needs at least one changed field")]
    EmptyReplacement,
    /// Order query start time follows its end time.
    #[error("order history start time is after the end time")]
    HistoryRange,
    /// A timestamp cannot be represented at the documented UTC millisecond precision.
    #[error("order history time must have exact millisecond precision")]
    TimestampPrecision,
}

fn valid_client_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_opaque(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_graphic())
}

macro_rules! order_identity {
    ($(#[doc = $doc:literal])+ $name:ident, $validation:ident, $error:ident) => {
        $(#[doc = $doc])+
        #[derive(Clone, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            /// Constructs a validated identity, preserving exact spelling.
            ///
            /// # Errors
            ///
            /// Rejects values outside the documented identity shape.
            pub fn new(value: impl AsRef<str>) -> Result<Self, OrderRequestError> {
                let value=value.as_ref();
                if !$validation(value) { return Err(OrderRequestError::$error); }
                Ok(Self(value.to_owned()))
            }

            /// Returns the original identifier explicitly. Treat it as account-sensitive evidence.
            #[must_use]
            pub fn as_str(&self) -> &str { &self.0 }
        }

        impl TryFrom<String> for $name {
            type Error = OrderRequestError;
            fn try_from(mut value: String) -> Result<Self, Self::Error> {
                if !$validation(&value) { value.zeroize(); return Err(OrderRequestError::$error); }
                Ok(Self(value))
            }
        }

        impl Drop for $name {
            fn drop(&mut self) { self.0.zeroize(); }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "([REDACTED])"))
            }
        }
    };
}

order_identity!(
    /// Caller-assigned unique order identifier, maximum 32 documented ASCII characters.
    /// The caller must ensure uniqueness within the account and preserve this identity across acknowledgments, queries, and uncertainty resolution.
    ClientOrderId,
    valid_client_id,
    ClientOrderId
);
order_identity!(
    /// Opaque provider-assigned Webull order identifier.
    OrderId,
    valid_opaque,
    OrderId
);
order_identity!(
    /// Provider identity of an order combination, distinct from its individual order identities.
    ComboOrderId,
    valid_opaque,
    ComboOrderId
);
order_identity!(
    /// Provider execution identity returned by Japanese order history.
    TradeId,
    valid_opaque,
    TradeId
);
order_identity!(
    /// Opaque execution record identifier from Hong Kong order queries.
    ExecutionId,
    valid_opaque,
    ExecutionId
);
order_identity!(
    /// Unmodified, opaque continuation key from a prior order query page.
    OrderPaginationKey,
    valid_opaque,
    PaginationKey
);

macro_rules! positive_decimal {
    ($(#[doc = $doc:literal])+ $name:ident, $error:ident) => {
        $(#[doc = $doc])+
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $name(Decimal);

        impl $name {
            /// Validates a strictly positive financial amount with exact precision.
            ///
            /// # Errors
            ///
            /// Zero or negative values are refused without rounding.
            pub fn new(value: Decimal) -> Result<Self,OrderRequestError> {
                if value <= Decimal::ZERO { return Err(OrderRequestError::$error); }
                Ok(Self(value))
            }

            /// Returns the exact decimal supplied by the caller.
            #[must_use]
            pub fn value(self) -> Decimal { self.0 }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok,S::Error> {
                let value=Zeroizing::new(self.0.to_string());
                serializer.serialize_str(&value)
            }
        }
    };
}

positive_decimal!(
    /// Strictly positive limit or stop price.
    OrderPrice,
    Price
);
positive_decimal!(
    /// Strictly positive share quantity, including fractional quantities.
    OrderQuantity,
    Quantity
);
positive_decimal!(
    /// Strictly positive cash amount for amount-based fractional equity orders.
    OrderCashAmount,
    CashAmount
);
