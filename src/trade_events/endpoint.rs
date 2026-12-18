// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

use std::fmt;

use url::{Host, Url};

use super::error::TradeEventError;
use crate::{Endpoints, Environment, Region};

/// Validated HTTP/2 trade-event service origin. TLS is required except on
/// exact loopback synthetic fixture endpoints.
#[derive(Clone, Eq, PartialEq)]
pub struct TradeEventEndpoint(pub(super) Url);

impl fmt::Debug for TradeEventEndpoint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("TradeEventEndpoint")
            .field(&self.0.as_str())
            .finish()
    }
}

impl TradeEventEndpoint {
    /// Selects the documented AU event host for production or test. For other
    /// deployments use [`Self::for_region`].
    ///
    /// # Errors
    /// Returns an endpoint validation failure if the documented URL is invalid.
    pub fn new(environment: Environment) -> Result<Self, TradeEventError> {
        Self::for_region(Region::Au, environment)
    }

    /// Selects the documented regional order-event origin for the chosen
    /// deployment. The same origin serves the gRPC and SSE channels.
    ///
    /// # Errors
    /// Returns a typed endpoint validation failure if the documented URL is
    /// invalid.
    pub fn for_region(region: Region, environment: Environment) -> Result<Self, TradeEventError> {
        let (production, test) = match region {
            Region::Us | Region::Br => ("events-api.webull.com", "events-api.sandbox.webull.com"),
            Region::Hk => ("events-api.webull.hk", "events-api.sandbox.webull.hk"),
            Region::Jp => (
                "events-api.webull.co.jp",
                "jp-openapi-events.uat.webullbroker.com",
            ),
            Region::Sg => (
                "events-api.webull.com.sg",
                "sg-events-api.uat.webullbroker.com",
            ),
            Region::Th => (
                "events-api.webull.co.th",
                "th-events-api.uat.webullbroker.com",
            ),
            Region::Au | Region::Za => (
                "events-api.webull.com.au",
                "au-events-api.uat.webullbroker.com",
            ),
            Region::My => (
                "events-api.webull.com.my",
                "my-events-api.uat.webullbroker.com",
            ),
            Region::Uk => (
                "events-api.webull-uk.com",
                "uk-events-api.uat.webullbroker.com",
            ),
            // The MX SDK environment table explicitly lists this UAT event
            // host. The MX event reference provides only a production host.
            Region::Mx => (
                "events-api.webull.com",
                "us-openapi-quotes-api.uat.webullbroker.com",
            ),
            Region::Eu => ("events-api.webull.eu", "eu-events-api.uat.webullbroker.com"),
        };
        let host = match environment {
            Environment::Production => production,
            Environment::Test => test,
        };
        Self::custom(&format!("https://{host}/"))
    }

    /// Configures a trusted secure event origin or an exact loopback fixture.
    /// The provider's fixed gRPC and SSE paths are appended to this origin.
    ///
    /// # Errors
    /// Rejects insecure remote URLs, credentials, queries, fragments, custom
    /// paths, missing hosts, or schemes other than HTTP(S).
    pub fn custom(origin: &str) -> Result<Self, TradeEventError> {
        let url = Url::parse(origin).map_err(|_| TradeEventError::InvalidEndpoint)?;
        if url.host().is_none()
            || url.cannot_be_a_base()
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.scheme(), "http" | "https")
        {
            return Err(TradeEventError::InvalidEndpoint);
        }
        if url.scheme() == "http"
            && !matches!(url.host(), Some(Host::Ipv4(ip)) if ip.is_loopback())
            && !matches!(url.host(), Some(Host::Ipv6(ip)) if ip.is_loopback())
            && !matches!(url.host(), Some(Host::Domain("localhost")))
        {
            return Err(TradeEventError::InvalidEndpoint);
        }
        Ok(Self(url))
    }

    /// Returns the normalized service origin.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub(super) fn for_rest(endpoints: &Endpoints) -> Result<Self, TradeEventError> {
        if !endpoints.uses_builtin_services() {
            return Err(TradeEventError::InvalidEndpoint);
        }
        match (endpoints.region(), endpoints.environment()) {
            (Some(region), Some(environment)) => Self::for_region(region, environment),
            _ => Err(TradeEventError::InvalidEndpoint),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_endpoints_match_all_documented_deployments() {
        use Environment::{Production, Test};
        use Region::{Au, Br, Eu, Hk, Jp, Mx, My, Sg, Th, Uk, Us, Za};

        let cases = [
            (Us, "events-api.webull.com", "events-api.sandbox.webull.com"),
            (Hk, "events-api.webull.hk", "events-api.sandbox.webull.hk"),
            (
                Jp,
                "events-api.webull.co.jp",
                "jp-openapi-events.uat.webullbroker.com",
            ),
            (
                Sg,
                "events-api.webull.com.sg",
                "sg-events-api.uat.webullbroker.com",
            ),
            (
                Th,
                "events-api.webull.co.th",
                "th-events-api.uat.webullbroker.com",
            ),
            (
                Au,
                "events-api.webull.com.au",
                "au-events-api.uat.webullbroker.com",
            ),
            (
                My,
                "events-api.webull.com.my",
                "my-events-api.uat.webullbroker.com",
            ),
            (
                Uk,
                "events-api.webull-uk.com",
                "uk-events-api.uat.webullbroker.com",
            ),
            (Br, "events-api.webull.com", "events-api.sandbox.webull.com"),
            (
                Mx,
                "events-api.webull.com",
                "us-openapi-quotes-api.uat.webullbroker.com",
            ),
            (
                Za,
                "events-api.webull.com.au",
                "au-events-api.uat.webullbroker.com",
            ),
            (
                Eu,
                "events-api.webull.eu",
                "eu-events-api.uat.webullbroker.com",
            ),
        ];
        for (region, production, test) in cases {
            for (environment, host) in [(Production, production), (Test, test)] {
                let endpoint = TradeEventEndpoint::for_region(region, environment)
                    .unwrap_or_else(|error| panic!("documented event endpoint: {error}"));
                assert_eq!(endpoint.as_str(), format!("https://{host}/"));
                let rest = Endpoints::new(region, environment)
                    .unwrap_or_else(|error| panic!("documented REST endpoint: {error}"));
                assert_eq!(TradeEventEndpoint::for_rest(&rest).ok(), Some(endpoint));
                let fixture =
                    Endpoints::custom_for_region(region, environment, "http://localhost/")
                        .unwrap_or_else(|error| panic!("regional fixture: {error}"));
                assert!(TradeEventEndpoint::for_rest(&fixture).is_err());
            }
        }
    }
}
