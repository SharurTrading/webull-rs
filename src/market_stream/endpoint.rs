// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

use std::fmt;

use url::{Host, Url};

use crate::{Endpoints, Environment, Region};

use super::connection::MarketStreamError;

/// Validated MQTT-over-WebSocket endpoint. The built-in values are taken from
/// the AU Data Streaming API connection table. Plain `ws` is permitted only
/// for exact loopback fixture hosts.
#[derive(Clone, Eq, PartialEq)]
pub struct MarketStreamEndpoint(pub(super) Url);

impl fmt::Debug for MarketStreamEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("MarketStreamEndpoint")
            .field(&self.0.as_str())
            .finish()
    }
}

impl MarketStreamEndpoint {
    /// Creates the documented AU production or test endpoint.
    ///
    /// # Errors
    /// Returns a typed error if the documented constant URL fails validation.
    pub fn new(environment: Environment) -> Result<Self, MarketStreamError> {
        let address = match environment {
            Environment::Production => "wss://data-api.webull.com.au:8883/mqtt",
            Environment::Test => "wss://data-api.uat.webullbroker.com:8883/mqtt",
        };
        Self::custom(address)
    }

    /// Configures an explicit secure or exact-loopback WebSocket endpoint.
    ///
    /// # Errors
    /// Rejects unencrypted remote endpoints and URL credentials, queries,
    /// fragments, missing hosts and non-WebSocket schemes.
    pub fn custom(address: &str) -> Result<Self, MarketStreamError> {
        let url = Url::parse(address).map_err(|_| MarketStreamError::InvalidEndpoint)?;
        if url.host().is_none()
            || url.cannot_be_a_base()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.scheme(), "ws" | "wss")
        {
            return Err(MarketStreamError::InvalidEndpoint);
        }
        if url.scheme() == "ws"
            && !matches!(url.host(), Some(Host::Ipv4(ip)) if ip.is_loopback())
            && !matches!(url.host(), Some(Host::Ipv6(ip)) if ip.is_loopback())
            && !matches!(url.host(), Some(Host::Domain("localhost")))
        {
            return Err(MarketStreamError::InvalidEndpoint);
        }
        Ok(Self(url))
    }

    /// Returns the normalized WebSocket endpoint URL.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub(super) fn for_rest(endpoints: &Endpoints) -> Result<Self, MarketStreamError> {
        match (endpoints.region(), endpoints.environment()) {
            (Some(Region::Au), Some(environment)) => Self::new(environment),
            _ => Err(MarketStreamError::InvalidEndpoint),
        }
    }
}
