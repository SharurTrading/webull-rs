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
    /// Selects the documented AU event host for production or test.
    ///
    /// # Errors
    /// Returns an endpoint validation failure if the documented URL is invalid.
    pub fn new(environment: Environment) -> Result<Self, TradeEventError> {
        Self::custom(match environment {
            Environment::Production => "https://events-api.webull.com.au/",
            Environment::Test => "https://au-events-api.uat.webullbroker.com/",
        })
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
        match (endpoints.region(), endpoints.environment()) {
            (Some(Region::Au), Some(environment)) => Self::new(environment),
            _ => Err(TradeEventError::InvalidEndpoint),
        }
    }
}
