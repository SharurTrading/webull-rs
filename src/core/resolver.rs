// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Caller-owned hostname resolution and numeric socket connection preparation.

use std::{
    collections::BTreeMap,
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
};

use thiserror::Error;
use tokio::net::TcpStream;
use url::{Host, Url};

/// Safe errors from caller-provided hostname resolution. These categories
/// contain no hostname, address, raw system error, or response payload.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum ResolveError {
    /// Resolving a non-loopback hostname requires an explicit caller resolver.
    #[error("hostname resolution requires a caller-owned resolver")]
    MissingResolver,
    /// The resolver had no mapping for the requested hostname.
    #[error("hostname is not configured in the resolver")]
    UnknownHost,
    /// The resolver did not provide any usable IP addresses.
    #[error("hostname resolution returned no addresses")]
    NoAddresses,
    /// A static address mapping was supplied with an invalid hostname.
    #[error("invalid resolver hostname")]
    InvalidHostname,
    /// The caller's resolution operation failed.
    #[error("hostname resolution failed")]
    Failed,
}

/// Future owned and polled by the outbound request or stream connection.
/// Dropping it cancels the library's local resolution wait.
pub type ResolveFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, ResolveError>> + Send + 'a>>;

/// Caller-owned resolver for secure Webull endpoint hostnames.
///
/// Implementations receive the normalized DNS hostname from the validated URL
/// and provide numeric IP addresses in their chosen connection preference order.
/// The configured URL's hostname and port still govern the HTTP Host, TLS SNI,
/// and certificate verification. The resolver does not replace endpoint identity.
///
/// The caller owns resolver I/O, runtime, and any tasks it uses. Implementations
/// must support cancellation by dropping their resolution future and own and
/// join their tasks. The client starts no resolver task, calls no blocking OS
/// resolver, and never resolves a hostname using an implicit fallback.
pub trait AddressResolver: Send + Sync {
    /// Resolves the supplied hostname into numeric IP addresses.
    ///
    /// The returned future runs on the caller's runtime as part of connection
    /// preparation and can be dropped when a deadline or cancellation occurs.
    fn resolve<'a>(&'a self, hostname: &'a str) -> ResolveFuture<'a>;
}

impl<R: AddressResolver + ?Sized> AddressResolver for Arc<R> {
    fn resolve<'a>(&'a self, hostname: &'a str) -> ResolveFuture<'a> {
        (**self).resolve(hostname)
    }
}

/// Resolver backed by explicit hostname-to-IP mappings supplied by the caller.
/// Useful when the caller completes OS/DNS lookup before entering async work or
/// maintains a separate address-discovery service. Mappings do not refresh on
/// their own; callers requiring dynamic refresh can provide `AddressResolver`.
#[derive(Clone, Debug, Default)]
pub struct StaticResolver {
    hosts: BTreeMap<String, Vec<IpAddr>>,
}

impl StaticResolver {
    /// Creates an empty static resolver.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs or replaces the addresses for one normalized hostname. The
    /// configured address order is preserved, and ports remain URL-owned.
    ///
    /// # Errors
    ///
    /// Returns [`ResolveError::InvalidHostname`] for an invalid DNS hostname
    /// or a numeric IP literal and [`ResolveError::NoAddresses`] for an empty
    /// address list.
    pub fn with_host(
        mut self,
        hostname: &str,
        addresses: Vec<IpAddr>,
    ) -> Result<Self, ResolveError> {
        let Host::Domain(hostname) =
            Host::parse(hostname).map_err(|_| ResolveError::InvalidHostname)?
        else {
            return Err(ResolveError::InvalidHostname);
        };
        if hostname.is_empty() {
            return Err(ResolveError::InvalidHostname);
        }
        if addresses.is_empty() {
            return Err(ResolveError::NoAddresses);
        }
        self.hosts.insert(hostname, addresses);
        Ok(self)
    }
}

impl AddressResolver for StaticResolver {
    fn resolve<'a>(&'a self, hostname: &'a str) -> ResolveFuture<'a> {
        Box::pin(async move {
            self.hosts
                .get(hostname)
                .cloned()
                .ok_or(ResolveError::UnknownHost)
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ConnectSocketError {
    InvalidEndpoint,
    Resolution(ResolveError),
    Io(io::ErrorKind),
}

/// Connects only to concrete numeric socket addresses; never invokes Tokio's
/// hostname `ToSocketAddrs` path, which can start a detached blocking resolver.
/// The caller's URL remains unchanged for HTTP and TLS authority.
pub(crate) async fn connect_socket(
    url: &Url,
    resolver: Option<&dyn AddressResolver>,
) -> Result<TcpStream, ConnectSocketError> {
    let host = url.host().ok_or(ConnectSocketError::InvalidEndpoint)?;
    let port = url
        .port_or_known_default()
        .ok_or(ConnectSocketError::InvalidEndpoint)?;
    let addresses = match host {
        Host::Ipv4(address) => vec![IpAddr::V4(address)],
        Host::Ipv6(address) => vec![IpAddr::V6(address)],
        // Exactly localhost is always a loopback fixture identity, independent
        // of caller resolver or ambient hosts-file configuration.
        Host::Domain("localhost") => vec![
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ],
        Host::Domain(hostname) => {
            let resolver = resolver.ok_or(ConnectSocketError::Resolution(
                ResolveError::MissingResolver,
            ))?;
            resolver
                .resolve(hostname)
                .await
                .map_err(ConnectSocketError::Resolution)?
        }
    };
    if addresses.is_empty() {
        return Err(ConnectSocketError::Resolution(ResolveError::NoAddresses));
    }
    let sockets = addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, port))
        .collect::<Vec<_>>();
    // Tokio iterates the numeric slice directly. No HTTP or authenticated
    // protocol request is sent while trying connection addresses.
    TcpStream::connect(sockets.as_slice())
        .await
        .map_err(|error| ConnectSocketError::Io(error.kind()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn static_mapping_normalizes_host_and_preserves_numeric_preference() {
        let addresses = vec![
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ];
        let resolver = StaticResolver::new()
            .with_host("EXAMPLE.test", addresses.clone())
            .expect("fixture resolver");
        assert_eq!(
            resolver
                .resolve("example.test")
                .await
                .expect("configured hostname"),
            addresses
        );
        assert_eq!(
            resolver.resolve("unknown.test").await,
            Err(ResolveError::UnknownHost)
        );
        assert!(matches!(
            StaticResolver::new().with_host("https://example.test", addresses.clone()),
            Err(ResolveError::InvalidHostname)
        ));
        assert!(matches!(
            StaticResolver::new().with_host("example.test", Vec::new()),
            Err(ResolveError::NoAddresses)
        ));
        assert!(matches!(
            StaticResolver::new().with_host("127.0.0.1", addresses),
            Err(ResolveError::InvalidHostname)
        ));
    }
}
