// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Access-token models and wire encoding.

mod model;
mod wire;

pub(crate) use model::is_valid_token_value;
pub use model::{AccessToken, ApiConfig, Authentication, TokenStatus, UnknownTokenStatus};
pub(crate) use wire::{decode_config, decode_token, encode_token_request};
