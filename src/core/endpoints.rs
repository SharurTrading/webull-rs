// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Webull API endpoint configuration.
//!
//! Built-in REST hosts come from the "API Environments" tables on each region's
//! official SDK documentation page:
//! [US](https://developer.webull.com/apis/docs/sdk),
//! [HK](https://developer.webull.hk/apis/docs/sdk),
//! [JP](https://developer.webull.co.jp/apis/docs/sdk),
//! [SG](https://developer.webull.com.sg/apis/docs/sdk),
//! [TH](https://developer.webull.co.th/apis/docs/sdk),
//! [AU](https://developer.webull.com.au/apis/docs/sdk),
//! [MY](https://developer.webull.com.my/apis/docs/sdk),
//! [UK](https://developer.webull-uk.com/apis/docs/sdk),
//! [BR](https://developer.webull.com.br/apis/docs/sdk),
//! [MX](https://developer.webull.com.mx/apis/docs/sdk),
//! [ZA](https://developer.webull.co.za/apis/docs/sdk), and
//! [EU](https://developer.webull.eu/apis/docs/sdk).
//!
//! A client targets exactly one region and one environment, chosen when the
//! [`Endpoints`] value is created and supplied to [`crate::Client::builder`].
//! Stock market streaming and trade events use their separately documented
//! service hosts for that same deployment. Broker API services are separate
//! from these product bindings.

use std::fmt;

use url::{Host, Url};

use crate::core::error::{ConfigurationError, Error};

/// A Webull region whose `OpenAPI` deployment a client targets.
///
/// The region id matches the official lowercase identifier used by the Webull
/// SDKs and returned by [`Region::as_str`]. Each region has one production and
/// one test REST host; see [`Endpoints`] and the module documentation for the
/// official tables.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum Region {
    /// United States (`us`).
    Us,
    /// Hong Kong (`hk`).
    Hk,
    /// Japan (`jp`).
    Jp,
    /// Singapore (`sg`).
    Sg,
    /// Thailand (`th`).
    Th,
    /// Australia (`au`).
    Au,
    /// Malaysia (`my`).
    My,
    /// United Kingdom (`uk`).
    Uk,
    /// Brazil (`br`).
    Br,
    /// Mexico (`mx`).
    Mx,
    /// South Africa (`za`).
    Za,
    /// European Union (`eu`).
    Eu,
}

impl Region {
    /// Parses an official region id, ignoring ASCII case.
    ///
    /// Returns `None` for unknown ids or values containing anything other than
    /// the id itself.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.to_ascii_lowercase().as_str() {
            "us" => Some(Self::Us),
            "hk" => Some(Self::Hk),
            "jp" => Some(Self::Jp),
            "sg" => Some(Self::Sg),
            "th" => Some(Self::Th),
            "au" => Some(Self::Au),
            "my" => Some(Self::My),
            "uk" => Some(Self::Uk),
            "br" => Some(Self::Br),
            "mx" => Some(Self::Mx),
            "za" => Some(Self::Za),
            "eu" => Some(Self::Eu),
            _ => None,
        }
    }

    /// Returns the canonical lowercase region id.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Us => "us",
            Self::Hk => "hk",
            Self::Jp => "jp",
            Self::Sg => "sg",
            Self::Th => "th",
            Self::Au => "au",
            Self::My => "my",
            Self::Uk => "uk",
            Self::Br => "br",
            Self::Mx => "mx",
            Self::Za => "za",
            Self::Eu => "eu",
        }
    }

    /// Returns the documented production and test REST hosts for this region.
    const fn hosts(self) -> (&'static str, &'static str) {
        match self {
            Self::Us => ("api.webull.com", "api.sandbox.webull.com"),
            Self::Hk => ("api.webull.hk", "api.sandbox.webull.hk"),
            Self::Jp => ("api.webull.co.jp", "jp-openapi-alb.uat.webullbroker.com"),
            Self::Sg => ("api.webull.com.sg", "sg-api.uat.webullbroker.com"),
            Self::Th => ("api.webull.co.th", "th-api.uat.webullbroker.com"),
            Self::Au | Self::Za => ("api.webull.com.au", "au-api.uat.webullbroker.com"),
            Self::My => ("api.webull.com.my", "my-api.uat.webullbroker.com"),
            Self::Uk => ("api.webull-uk.com", "uk-api.uat.webullbroker.com"),
            Self::Br | Self::Mx => ("api.webull.com", "us-openapi-alb.uat.webullbroker.com"),
            Self::Eu => ("api.webull.eu", "eu-api.uat.webullbroker.com"),
        }
    }
}

impl fmt::Display for Region {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Deployment environment within a [`Region`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum Environment {
    /// Production environment.
    Production,
    /// Test environment (called sandbox in some regional documentation).
    Test,
}

impl Environment {
    /// Returns the canonical environment label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Test => "test",
        }
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// REST endpoint for one Webull region/environment deployment.
///
/// A client targets exactly one deployment. Built-in deployments hold the
/// parsed base [`Url`] and their [`Region`]/[`Environment`] metadata. Explicit
/// endpoints may declare the regional dialect with [`Endpoints::custom_for_region`].
/// They do not implicitly select other service hosts. Equality distinguishes
/// a built-in deployment from an explicit endpoint even at the same base URL.
#[derive(Clone, Eq, PartialEq)]
pub struct Endpoints {
    api_base: Url,
    region: Option<Region>,
    environment: Option<Environment>,
    builtin: bool,
}

impl fmt::Debug for Endpoints {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Endpoints")
            .field("api_base", &self.api_base.as_str())
            .field("region", &self.region)
            .field("environment", &self.environment)
            .field("builtin", &self.builtin)
            .finish()
    }
}

impl Endpoints {
    /// Creates the REST endpoint for one Webull region and environment.
    ///
    /// The host is selected from the official production/test REST table for
    /// the region. A client targets exactly one region/environment pair.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] if the selected built-in base cannot
    /// be parsed as a valid endpoint. The documented table is covered by
    /// tests.
    pub fn new(region: Region, environment: Environment) -> Result<Self, Error> {
        let (production, test) = region.hosts();
        let host = match environment {
            Environment::Production => production,
            Environment::Test => test,
        };
        let api_base = validated_base(&format!("https://{host}/")).map_err(Error::Configuration)?;
        Ok(Self {
            api_base,
            region: Some(region),
            environment: Some(environment),
            builtin: true,
        })
    }

    /// Creates an explicit REST endpoint base URL for a custom deployment or
    /// loopback fixture.
    ///
    /// A trailing slash is added to the base path so request paths join under
    /// it. The returned value exposes the normalized base through
    /// [`Self::api_base`] and reports no built-in region or environment
    /// metadata.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] for malformed or non-base URLs,
    /// non-HTTPS remote endpoints, or URLs carrying credentials, a query, or a
    /// fragment. Plain HTTP is accepted only for exact loopback fixture hosts.
    pub fn custom(api_base: &str) -> Result<Self, Error> {
        let url = validated_base(api_base).map_err(Error::Configuration)?;
        Ok(Self {
            api_base: url,
            region: None,
            environment: None,
            builtin: false,
        })
    }

    /// Creates an explicit REST base with a documented region and environment
    /// for regional wire semantics and default rate limits. Useful for trusted
    /// deployment overrides and regional loopback protocol fixtures.
    ///
    /// Streaming and event connections still require explicit endpoints when
    /// using this constructor. Loopback REST pools remain private.
    ///
    /// # Errors
    ///
    /// Applies the same URL validation as [`Self::custom`].
    pub fn custom_for_region(
        region: Region,
        environment: Environment,
        api_base: &str,
    ) -> Result<Self, Error> {
        let mut endpoints = Self::custom(api_base)?;
        endpoints.region = Some(region);
        endpoints.environment = Some(environment);
        Ok(endpoints)
    }

    /// Returns the declared region, or `None` for an unqualified custom endpoint.
    #[must_use]
    pub fn region(&self) -> Option<Region> {
        self.region
    }

    /// Returns the declared environment, or `None` for an unqualified custom endpoint.
    #[must_use]
    pub fn environment(&self) -> Option<Environment> {
        self.environment
    }

    /// Returns the configured REST base URL.
    #[must_use]
    pub fn api_base(&self) -> &str {
        self.api_base.as_str()
    }

    pub(crate) const fn uses_builtin_services(&self) -> bool {
        self.builtin
    }

    pub(crate) fn rate_pool_origin(&self) -> Option<String> {
        (!has_loopback_host(&self.api_base)).then(|| self.api_base.origin().ascii_serialization())
    }

    pub(crate) fn url(&self, path: &str) -> Result<Url, Error> {
        let url = self
            .api_base
            .join(path.trim_start_matches('/'))
            .map_err(|_| Error::Configuration(ConfigurationError::InvalidEndpoint))?;
        if url.origin() != self.api_base.origin()
            || !url.path().starts_with(self.api_base.path())
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::Configuration(ConfigurationError::InvalidEndpoint));
        }
        Ok(url)
    }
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

    const DOCUMENTED_ENDPOINTS: [(Region, Environment, &str); 24] = [
        (
            Region::Us,
            Environment::Production,
            "https://api.webull.com/",
        ),
        (
            Region::Us,
            Environment::Test,
            "https://api.sandbox.webull.com/",
        ),
        (
            Region::Hk,
            Environment::Production,
            "https://api.webull.hk/",
        ),
        (
            Region::Hk,
            Environment::Test,
            "https://api.sandbox.webull.hk/",
        ),
        (
            Region::Jp,
            Environment::Production,
            "https://api.webull.co.jp/",
        ),
        (
            Region::Jp,
            Environment::Test,
            "https://jp-openapi-alb.uat.webullbroker.com/",
        ),
        (
            Region::Sg,
            Environment::Production,
            "https://api.webull.com.sg/",
        ),
        (
            Region::Sg,
            Environment::Test,
            "https://sg-api.uat.webullbroker.com/",
        ),
        (
            Region::Th,
            Environment::Production,
            "https://api.webull.co.th/",
        ),
        (
            Region::Th,
            Environment::Test,
            "https://th-api.uat.webullbroker.com/",
        ),
        (
            Region::Au,
            Environment::Production,
            "https://api.webull.com.au/",
        ),
        (
            Region::Au,
            Environment::Test,
            "https://au-api.uat.webullbroker.com/",
        ),
        (
            Region::My,
            Environment::Production,
            "https://api.webull.com.my/",
        ),
        (
            Region::My,
            Environment::Test,
            "https://my-api.uat.webullbroker.com/",
        ),
        (
            Region::Uk,
            Environment::Production,
            "https://api.webull-uk.com/",
        ),
        (
            Region::Uk,
            Environment::Test,
            "https://uk-api.uat.webullbroker.com/",
        ),
        (
            Region::Br,
            Environment::Production,
            "https://api.webull.com/",
        ),
        (
            Region::Br,
            Environment::Test,
            "https://us-openapi-alb.uat.webullbroker.com/",
        ),
        (
            Region::Mx,
            Environment::Production,
            "https://api.webull.com/",
        ),
        (
            Region::Mx,
            Environment::Test,
            "https://us-openapi-alb.uat.webullbroker.com/",
        ),
        (
            Region::Za,
            Environment::Production,
            "https://api.webull.com.au/",
        ),
        (
            Region::Za,
            Environment::Test,
            "https://au-api.uat.webullbroker.com/",
        ),
        (
            Region::Eu,
            Environment::Production,
            "https://api.webull.eu/",
        ),
        (
            Region::Eu,
            Environment::Test,
            "https://eu-api.uat.webullbroker.com/",
        ),
    ];

    const REGION_IDS: [(Region, &str); 12] = [
        (Region::Us, "us"),
        (Region::Hk, "hk"),
        (Region::Jp, "jp"),
        (Region::Sg, "sg"),
        (Region::Th, "th"),
        (Region::Au, "au"),
        (Region::My, "my"),
        (Region::Uk, "uk"),
        (Region::Br, "br"),
        (Region::Mx, "mx"),
        (Region::Za, "za"),
        (Region::Eu, "eu"),
    ];

    #[test]
    fn built_in_endpoints_match_documented_hosts_and_metadata() {
        for (region, environment, expected_base) in DOCUMENTED_ENDPOINTS {
            let endpoints = Endpoints::new(region, environment).unwrap_or_else(|error| {
                panic!("documented endpoint {region}/{environment} must build: {error}")
            });
            assert_eq!(endpoints.api_base(), expected_base);
            assert_eq!(endpoints.region(), Some(region));
            assert_eq!(endpoints.environment(), Some(environment));
            let url = endpoints
                .url("openapi/config")
                .unwrap_or_else(|error| panic!("built-in endpoint must resolve: {error}"));
            assert_eq!(
                url.as_str(),
                format!("{expected_base}openapi/config"),
                "{region}/{environment}"
            );
        }
    }

    #[test]
    fn built_in_metadata_distinguishes_regions_sharing_a_host() {
        let us = Endpoints::new(Region::Us, Environment::Production)
            .unwrap_or_else(|error| panic!("US endpoint must build: {error}"));
        let br = Endpoints::new(Region::Br, Environment::Production)
            .unwrap_or_else(|error| panic!("BR endpoint must build: {error}"));
        let mx = Endpoints::new(Region::Mx, Environment::Production)
            .unwrap_or_else(|error| panic!("MX endpoint must build: {error}"));
        assert_eq!(us.api_base(), br.api_base());
        assert_eq!(br.api_base(), mx.api_base());
        assert_ne!(us, br);
        assert_ne!(br, mx);
    }

    #[test]
    fn region_ids_parse_case_insensitively_and_round_trip() {
        for (region, id) in REGION_IDS {
            assert_eq!(region.as_str(), id);
            assert_eq!(region.to_string(), id);
            assert_eq!(Region::from_id(id), Some(region));
            assert_eq!(Region::from_id(&id.to_ascii_uppercase()), Some(region));
            assert_eq!(Region::from_id(&format!("{id} ")), None);
        }
        for unknown in ["", "zz", "us-ny", "gb", "australia"] {
            assert_eq!(Region::from_id(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn environment_labels_are_stable() {
        assert_eq!(Environment::Production.as_str(), "production");
        assert_eq!(Environment::Test.as_str(), "test");
        assert_eq!(Environment::Production.to_string(), "production");
        assert_eq!(Environment::Test.to_string(), "test");
    }

    #[test]
    fn custom_endpoints_have_no_built_in_metadata() {
        let endpoints = Endpoints::custom("https://api.webull.com.au/")
            .unwrap_or_else(|error| panic!("custom URL must be valid: {error}"));
        assert_eq!(endpoints.region(), None);
        assert_eq!(endpoints.environment(), None);
        assert_ne!(
            endpoints,
            Endpoints::new(Region::Au, Environment::Production)
                .unwrap_or_else(|error| panic!("AU endpoint must build: {error}"))
        );
    }

    #[test]
    fn regional_custom_endpoint_retains_dialect_without_builtin_routing() {
        let endpoint = Endpoints::custom_for_region(
            Region::Jp,
            Environment::Test,
            "http://127.0.0.1:8080/fixture",
        )
        .unwrap_or_else(|error| panic!("regional fixture must build: {error}"));
        assert_eq!(endpoint.region(), Some(Region::Jp));
        assert_eq!(endpoint.environment(), Some(Environment::Test));
        assert_eq!(endpoint.api_base(), "http://127.0.0.1:8080/fixture/");
        assert_eq!(endpoint.rate_pool_origin(), None);
        assert!(!endpoint.uses_builtin_services());
        let built_in = Endpoints::new(Region::Jp, Environment::Test)
            .unwrap_or_else(|error| panic!("documented deployment must build: {error}"));
        assert!(built_in.uses_builtin_services());
        let explicit =
            Endpoints::custom_for_region(Region::Jp, Environment::Test, built_in.api_base())
                .unwrap_or_else(|error| panic!("explicit deployment must build: {error}"));
        assert_ne!(explicit, built_in);
        assert!(matches!(
            Endpoints::custom_for_region(Region::Jp, Environment::Test, "http://example.test/"),
            Err(Error::Configuration(ConfigurationError::InsecureEndpoint))
        ));
    }

    #[test]
    fn custom_endpoints_reject_ambiguous_or_insecure_bases() {
        let cases = [
            (
                "https://user:password@example.test/",
                ConfigurationError::SensitiveEndpointComponents,
            ),
            (
                "https://example.test/?tenant=secret",
                ConfigurationError::SensitiveEndpointComponents,
            ),
            (
                "https://example.test/#fragment",
                ConfigurationError::SensitiveEndpointComponents,
            ),
            ("file:///tmp/webull", ConfigurationError::InvalidEndpoint),
            ("https://", ConfigurationError::InvalidEndpoint),
            (
                "http://gateway.example.test/",
                ConfigurationError::InsecureEndpoint,
            ),
            (
                "http://127.0.0.1.example.test/",
                ConfigurationError::InsecureEndpoint,
            ),
        ];
        for (invalid, expected) in cases {
            let error = Endpoints::custom(invalid)
                .err()
                .unwrap_or_else(|| panic!("{invalid:?} must be rejected"));
            assert!(
                matches!(&error, Error::Configuration(observed) if *observed == expected),
                "{invalid:?}: expected {expected:?}, got {error:?}"
            );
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
    fn resolved_route_cannot_escape_the_configured_deployment_or_base_path() {
        let endpoints = Endpoints::custom("https://example.test/fixture/")
            .expect("fixture endpoint must be valid");
        for route in [
            "https://other.test/endpoint",
            "../endpoint",
            "%2e%2e/endpoint",
            "openapi/config?unexpected=query",
            "openapi/config#fragment",
        ] {
            assert!(matches!(
                endpoints.url(route),
                Err(Error::Configuration(ConfigurationError::InvalidEndpoint))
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
            assert_eq!(endpoints.region(), None);
            assert_eq!(endpoints.environment(), None);
        }
    }
}
