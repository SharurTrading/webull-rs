// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Client construction, signed HTTP transport, and token lifecycle.

mod api;
mod builder;
mod rest_connection;
pub(crate) mod transport;

pub use api::Client;
pub(crate) use api::MutationRoute;
pub use builder::ClientBuilder;
pub(crate) use transport::AdmissionClass;
