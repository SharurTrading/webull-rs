// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull app authentication: credentials, request signing, and access tokens.

mod credentials;
mod signing;
mod token;

pub use credentials::Credentials;
pub use signing::SignatureAlgorithm;
pub(crate) use signing::{
    HEADER_APP_KEY, HEADER_HOST, HEADER_NONCE, HEADER_SIGNATURE_ALGORITHM,
    HEADER_SIGNATURE_VERSION, HEADER_TIMESTAMP, SIGNATURE_VERSION, SigningInputs, canonical_query,
    sign, sign_event_body,
};
pub use token::{AccessToken, ApiConfig, Authentication, TokenStatus, UnknownTokenStatus};
pub(crate) use token::{decode_config, decode_token, encode_token_request, is_valid_token_value};
