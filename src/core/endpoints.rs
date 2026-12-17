// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull API endpoint configuration.

use url::{Host, Url};

use crate::core::error::{ConfigurationError, Error};

/// REST endpoint for one Webull `OpenAPI` deployment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Endpoints {
    api_base: String,
}

impl Endpoints {
    /// Returns the Webull Australia production API endpoint.
    #[must_use]
    pub fn au_production() -> Self {
        Self {
            api_base: "https://api.webull.com.au/".to_owned(),
        }
    }

    /// Returns the Webull Australia test API endpoint.
    #[must_use]
    pub fn au_test() -> Self {
        Self {
            api_base: "https://au-api.uat.webullbroker.com/".to_owned(),
        }
    }

    /// Creates an explicit REST endpoint base URL.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] for malformed or non-base URLs,
    /// non-HTTPS remote endpoints, or URLs carrying credentials, a query, or a
    /// fragment. Plain HTTP is accepted only for exact loopback fixture hosts.
    pub fn custom(api_base: &str) -> Result<Self, Error> {
        let mut url = Url::parse(api_base)
            .map_err(|_| Error::Configuration(ConfigurationError::InvalidEndpoint))?;
        if url.cannot_be_a_base() || !matches!(url.scheme(), "http" | "https") {
            return Err(Error::Configuration(ConfigurationError::InvalidEndpoint));
        }
        if url.host().is_none() {
            return Err(Error::Configuration(ConfigurationError::InvalidEndpoint));
        }
        if url.scheme() == "http" && !has_loopback_host(&url) {
            return Err(Error::Configuration(ConfigurationError::InsecureEndpoint));
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Configuration(
                ConfigurationError::SensitiveEndpointComponents,
            ));
        }
        if !url.path().ends_with('/') {
            let path = format!("{}/", url.path());
            url.set_path(&path);
        }
        Ok(Self {
            api_base: url.into(),
        })
    }

    /// Returns the configured REST base URL.
    #[must_use]
    pub fn api_base(&self) -> &str {
        &self.api_base
    }

    pub(crate) fn url(&self, path: &str) -> Result<Url, Error> {
        let base = Url::parse(&self.api_base)
            .map_err(|_| Error::Configuration(ConfigurationError::InvalidEndpoint))?;
        base.join(path.trim_start_matches('/'))
            .map_err(|_| Error::Configuration(ConfigurationError::InvalidEndpoint))
    }
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::au_production()
    }
}

fn has_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_endpoints_match_the_documented_au_hosts() {
        assert_eq!(
            Endpoints::au_production().api_base(),
            "https://api.webull.com.au/"
        );
        assert_eq!(
            Endpoints::au_test().api_base(),
            "https://au-api.uat.webullbroker.com/"
        );
        assert_eq!(Endpoints::default(), Endpoints::au_production());
    }

    #[test]
    fn custom_endpoints_reject_ambiguous_or_insecure_bases() {
        for invalid in [
            "https://user:password@example.test/",
            "https://example.test/?tenant=secret",
            "https://example.test/#fragment",
            "file:///tmp/webull",
            "https://",
            "http://gateway.example.test/",
            "http://127.0.0.1.example.test/",
        ] {
            assert!(matches!(
                Endpoints::custom(invalid),
                Err(Error::Configuration(
                    ConfigurationError::InvalidEndpoint
                        | ConfigurationError::InsecureEndpoint
                        | ConfigurationError::SensitiveEndpointComponents
                ))
            ));
        }
    }

    #[test]
    fn custom_endpoints_allow_plain_http_only_on_exact_loopback_hosts() {
        for loopback in [
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
            "http://localhost:8080/prefix",
        ] {
            let endpoints = Endpoints::custom(loopback)
                .unwrap_or_else(|error| panic!("fixture URL must be valid: {error}"));
            assert!(endpoints.api_base().ends_with('/'));
        }
    }
}
