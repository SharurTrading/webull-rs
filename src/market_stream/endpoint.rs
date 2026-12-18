// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

use std::fmt;

use url::{Host, Url};

use crate::{Endpoints, Environment, Region};

use super::connection::MarketStreamError;

/// Validated MQTT-over-WebSocket endpoint. The built-in hosts come from the
/// regional Data Streaming API and SDK environment tables. Plain `ws` is
/// permitted only for exact loopback fixture hosts.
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
    /// Creates the documented AU production or test endpoint. For other
    /// deployments use [`Self::for_region`].
    ///
    /// # Errors
    /// Returns a typed error if the documented constant URL fails validation.
    pub fn new(environment: Environment) -> Result<Self, MarketStreamError> {
        Self::for_region(Region::Au, environment)
    }

    /// Selects the documented regional market-data broker over secure
    /// WebSocket. Broker origins deliberately differ from REST origins.
    /// See the regional streaming and SDK endpoint tables in the repository's
    /// deployment documentation.
    ///
    /// # Errors
    /// Returns a typed error if the documented URL fails validation.
    pub fn for_region(region: Region, environment: Environment) -> Result<Self, MarketStreamError> {
        let (production, test) = match region {
            Region::Us => ("data-api.webull.com", "data-api.sandbox.webull.com"),
            Region::Hk => ("data-api.webull.hk", "data-api.sandbox.webull.hk"),
            Region::Jp => ("data-api.webull.co.jp", "data-api.uat.webullbroker.com"),
            Region::Sg => ("data-api.webull.com.sg", "data-api.uat.webullbroker.com"),
            Region::Th => ("data-api.webull.co.th", "data-api.uat.webullbroker.com"),
            Region::Au | Region::Za => ("data-api.webull.com.au", "data-api.uat.webullbroker.com"),
            Region::My => ("data-api.webull.com.my", "data-api.uat.webullbroker.com"),
            Region::Uk => ("data-api.webull-uk.com", "data-api.uat.webullbroker.com"),
            Region::Br | Region::Mx | Region::Eu => {
                ("data-api.webull.com", "us-data-api.uat.webullbroker.com")
            }
        };
        let host = match environment {
            Environment::Production => production,
            Environment::Test => test,
        };
        Self::custom(&format!("wss://{host}:8883/mqtt"))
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
        if !endpoints.uses_builtin_services() {
            return Err(MarketStreamError::InvalidEndpoint);
        }
        match (endpoints.region(), endpoints.environment()) {
            (Some(region), Some(environment)) => Self::for_region(region, environment),
            _ => Err(MarketStreamError::InvalidEndpoint),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_market_endpoints_match_all_documented_deployments() {
        use Environment::{Production, Test};
        use Region::{Au, Br, Eu, Hk, Jp, Mx, My, Sg, Th, Uk, Us, Za};

        let cases = [
            (Us, "data-api.webull.com", "data-api.sandbox.webull.com"),
            (Hk, "data-api.webull.hk", "data-api.sandbox.webull.hk"),
            (Jp, "data-api.webull.co.jp", "data-api.uat.webullbroker.com"),
            (
                Sg,
                "data-api.webull.com.sg",
                "data-api.uat.webullbroker.com",
            ),
            (Th, "data-api.webull.co.th", "data-api.uat.webullbroker.com"),
            (
                Au,
                "data-api.webull.com.au",
                "data-api.uat.webullbroker.com",
            ),
            (
                My,
                "data-api.webull.com.my",
                "data-api.uat.webullbroker.com",
            ),
            (
                Uk,
                "data-api.webull-uk.com",
                "data-api.uat.webullbroker.com",
            ),
            (
                Br,
                "data-api.webull.com",
                "us-data-api.uat.webullbroker.com",
            ),
            (
                Mx,
                "data-api.webull.com",
                "us-data-api.uat.webullbroker.com",
            ),
            (
                Za,
                "data-api.webull.com.au",
                "data-api.uat.webullbroker.com",
            ),
            (
                Eu,
                "data-api.webull.com",
                "us-data-api.uat.webullbroker.com",
            ),
        ];
        for (region, production, test) in cases {
            for (environment, host) in [(Production, production), (Test, test)] {
                let endpoint = MarketStreamEndpoint::for_region(region, environment)
                    .unwrap_or_else(|error| panic!("documented stream endpoint: {error}"));
                assert_eq!(endpoint.as_str(), format!("wss://{host}:8883/mqtt"));
                let rest = Endpoints::new(region, environment)
                    .unwrap_or_else(|error| panic!("documented REST endpoint: {error}"));
                assert_eq!(MarketStreamEndpoint::for_rest(&rest).ok(), Some(endpoint));
                let fixture =
                    Endpoints::custom_for_region(region, environment, "http://localhost/")
                        .unwrap_or_else(|error| panic!("regional fixture: {error}"));
                assert!(MarketStreamEndpoint::for_rest(&fixture).is_err());
            }
        }
    }
}
