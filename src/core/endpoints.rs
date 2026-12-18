// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull API endpoint configuration.

use std::{fmt, sync::LazyLock};

use url::{Host, Url};

use crate::core::error::{ConfigurationError, Error};

const AU_PRODUCTION_API_BASE: &str = "https://api.webull.com.au/";
const AU_TEST_API_BASE: &str = "https://au-api.uat.webullbroker.com/";

static AU_PRODUCTION_URL: LazyLock<Result<Url, ConfigurationError>> =
    LazyLock::new(|| validated_base(AU_PRODUCTION_API_BASE));
static AU_TEST_URL: LazyLock<Result<Url, ConfigurationError>> =
    LazyLock::new(|| validated_base(AU_TEST_API_BASE));

/// REST endpoint for one Webull `OpenAPI` deployment.
///
/// The hosted hosts follow the
/// [Webull AU environment endpoints](https://developer.webull.com.au/apis/docs/ai-friendly-resources/skills/).
/// The base URL is validated and parsed once. Custom endpoints hold the parsed
/// [`Url`]; the built-in endpoints parse their documented literals once on
/// first use rather than re-parsing on every request.
#[derive(Clone)]
pub struct Endpoints {
    api_base: EndpointBase,
}

#[derive(Clone)]
enum EndpointBase {
    AuProduction,
    AuTest,
    Custom(Url),
}

impl fmt::Debug for Endpoints {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Endpoints")
            .field("api_base", &self.api_base())
            .finish()
    }
}

impl PartialEq for Endpoints {
    fn eq(&self, other: &Self) -> bool {
        self.api_base() == other.api_base()
    }
}

impl Eq for Endpoints {}

impl Endpoints {
    /// Returns the Webull Australia production API endpoint.
    #[must_use]
    pub fn au_production() -> Self {
        Self {
            api_base: EndpointBase::AuProduction,
        }
    }

    /// Returns the Webull Australia test API endpoint.
    #[must_use]
    pub fn au_test() -> Self {
        Self {
            api_base: EndpointBase::AuTest,
        }
    }

    /// Creates an explicit REST endpoint base URL.
    ///
    /// A trailing slash is added to the base path so request paths join under
    /// it. The returned value exposes the normalized base through
    /// [`Self::api_base`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] for malformed or non-base URLs,
    /// non-HTTPS remote endpoints, or URLs carrying credentials, a query, or a
    /// fragment. Plain HTTP is accepted only for exact loopback fixture hosts.
    pub fn custom(api_base: &str) -> Result<Self, Error> {
        let url = validated_base(api_base).map_err(Error::Configuration)?;
        Ok(Self {
            api_base: EndpointBase::Custom(url),
        })
    }

    /// Returns the configured REST base URL.
    #[must_use]
    pub fn api_base(&self) -> &str {
        match &self.api_base {
            EndpointBase::AuProduction => AU_PRODUCTION_API_BASE,
            EndpointBase::AuTest => AU_TEST_API_BASE,
            EndpointBase::Custom(url) => url.as_str(),
        }
    }

    pub(crate) fn url(&self, path: &str) -> Result<Url, Error> {
        let base = self.base_url()?;
        base.join(path.trim_start_matches('/'))
            .map_err(|_| Error::Configuration(ConfigurationError::InvalidEndpoint))
    }

    fn base_url(&self) -> Result<&Url, Error> {
        match &self.api_base {
            EndpointBase::AuProduction => hosted_url(&AU_PRODUCTION_URL),
            EndpointBase::AuTest => hosted_url(&AU_TEST_URL),
            EndpointBase::Custom(url) => Ok(url),
        }
    }
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::au_production()
    }
}

fn hosted_url(
    url: &'static LazyLock<Result<Url, ConfigurationError>>,
) -> Result<&'static Url, Error> {
    let parsed: &'static Result<Url, ConfigurationError> = url;
    parsed
        .as_ref()
        .map_err(|error| Error::Configuration(*error))
}

fn validated_base(api_base: &str) -> Result<Url, ConfigurationError> {
    let mut url = Url::parse(api_base).map_err(|_| ConfigurationError::InvalidEndpoint)?;
    if url.cannot_be_a_base() || !matches!(url.scheme(), "http" | "https") {
        return Err(ConfigurationError::InvalidEndpoint);
    }
    if url.host().is_none() {
        return Err(ConfigurationError::InvalidEndpoint);
    }
    if url.scheme() == "http" && !has_loopback_host(&url) {
        return Err(ConfigurationError::InsecureEndpoint);
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ConfigurationError::SensitiveEndpointComponents);
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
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
        assert_eq!(
            Endpoints::custom("https://api.webull.com.au")
                .unwrap_or_else(|error| panic!("documented host must be valid: {error}")),
            Endpoints::au_production()
        );
    }

    #[test]
    fn hosted_endpoints_resolve_paths_under_the_documented_base() {
        let production = Endpoints::au_production()
            .url("/openapi/config")
            .unwrap_or_else(|error| panic!("hosted endpoint must resolve: {error}"));
        assert_eq!(
            production.as_str(),
            "https://api.webull.com.au/openapi/config"
        );
        let test = Endpoints::au_test()
            .url("openapi/config")
            .unwrap_or_else(|error| panic!("hosted endpoint must resolve: {error}"));
        assert_eq!(
            test.as_str(),
            "https://au-api.uat.webullbroker.com/openapi/config"
        );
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
    fn custom_endpoints_normalize_base_paths_without_double_encoding() {
        let endpoints = Endpoints::custom("https://example.test/my prefix")
            .unwrap_or_else(|error| panic!("base URL must be valid: {error}"));
        assert_eq!(endpoints.api_base(), "https://example.test/my%20prefix/");
        let url = endpoints
            .url("openapi/config")
            .unwrap_or_else(|error| panic!("base URL must resolve: {error}"));
        assert_eq!(
            url.as_str(),
            "https://example.test/my%20prefix/openapi/config"
        );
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
