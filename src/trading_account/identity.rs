// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Validated provider identities used by account and instrument queries.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Invalid account or instrument request data, rejected before network work.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
#[non_exhaustive]
pub enum AccountRequestError {
    /// An identity or cursor was empty or contained nondisplay characters.
    #[error("invalid {field}")]
    Identity {
        /// Identity field whose shape failed validation.
        field: &'static str,
    },
    /// Instrument symbol filters must contain between one and 100 symbols.
    #[error("stock instrument symbol filter must contain 1 to 100 symbols")]
    SymbolCount,
    /// Instrument symbol filters may not repeat symbols.
    #[error("duplicate stock instrument symbol")]
    DuplicateSymbol,
    /// The provider ignores the sub-category filter when symbols are supplied.
    #[error("stock symbol and instrument sub-category filters are mutually exclusive")]
    ConflictingInstrumentFilters,
    /// A currency identifier was not a three-letter uppercase code.
    #[error("invalid currency code")]
    Currency,
}

fn validate_identity(value: &str, field: &'static str) -> Result<(), AccountRequestError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(AccountRequestError::Identity { field });
    }
    Ok(())
}

// Opaque provider strings all preserve their original spelling. Validate the
// documented string representation without inferring a numeric ID grammar.
macro_rules! opaque_identity {
    ($(#[doc = $doc:literal])+ $name:ident, $field:literal) => {
        $(#[doc = $doc])+
        #[derive(Clone, Eq, Hash, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            /// Validates a non-empty, visible-ASCII provider string.
            ///
            /// # Errors
            ///
            /// Returns [`AccountRequestError::Identity`] for an empty value,
            /// whitespace, or non-ASCII graphic characters.
            pub fn new(input: impl AsRef<str>) -> Result<Self, AccountRequestError> {
                let value = input.as_ref();
                validate_identity(value, $field)?;
                Ok(Self(value.to_owned()))
            }

            /// Returns the exact provider value, without normalization.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = AccountRequestError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                validate_identity(&value, $field)?;
                Ok(Self(value))
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "([REDACTED])"))
            }
        }
    };
}

opaque_identity!(
    /// Opaque Webull account identifier; never coerced to a numeric value.
    AccountId,
    "account_id"
);
opaque_identity!(
    /// Webull user identifier reported by account discovery.
    UserId,
    "user_id"
);
opaque_identity!(
    /// Brokerage account number, distinct from Webull's account identifier.
    AccountNumber,
    "account_number"
);
opaque_identity!(
    /// Unique position identity reported by the account positions endpoint.
    PositionId,
    "position_id"
);
opaque_identity!(
    /// Provider identity of a leg in read-only regional account position evidence.
    PositionLegId,
    "leg_id"
);
opaque_identity!(
    /// Provider identity of an item within one account position.
    PositionItemId,
    "item_id"
);
opaque_identity!(
    /// Opaque continuation key emitted by instrument profile pagination.
    /// Pass it back unchanged when requesting the next page.
    InstrumentPaginationKey,
    "pagination_key"
);

/// Read-only holding symbol. Bond symbols can contain internal ASCII spaces.
///
/// The account reader checks the instrument type before returning such a symbol.
/// A position symbol is never a stock request filter.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[serde(try_from = "String")]
pub struct PositionSymbol(String);

impl PositionSymbol {
    /// Returns the exact provider spelling, including repeated internal spaces.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PositionSymbol {
    type Error = AccountRequestError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty()
            || value.starts_with(' ')
            || value.ends_with(' ')
            || !value
                .bytes()
                .all(|byte| byte == b' ' || crate::market_data::StockSymbol::valid_byte(byte))
        {
            return Err(AccountRequestError::Identity { field: "symbol" });
        }
        Ok(Self(value))
    }
}

/// Exact currency code returned by the provider. AU schema examples list USD;
/// any other well-formed code remains its own currency and does not establish
/// support for another trading market.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String")]
pub struct CurrencyCode(String);

impl CurrencyCode {
    /// Validates a three-letter uppercase currency code.
    ///
    /// # Errors
    ///
    /// Returns [`AccountRequestError::Currency`] for invalid spellings.
    pub fn new(input: impl AsRef<str>) -> Result<Self, AccountRequestError> {
        let code = input.as_ref();
        validate_currency(code)?;
        Ok(Self(code.to_owned()))
    }

    /// Returns the exact reported currency code.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CurrencyCode {
    type Error = AccountRequestError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        validate_currency(&value)?;
        Ok(Self(value))
    }
}

fn validate_currency(value: &str) -> Result<(), AccountRequestError> {
    if value.len() != 3 || !value.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(AccountRequestError::Currency);
    }
    Ok(())
}
