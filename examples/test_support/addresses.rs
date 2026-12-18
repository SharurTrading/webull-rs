// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Resolve test endpoints synchronously on the probe's caller thread.

use std::net::ToSocketAddrs;

use url::{Host, Url};
use webull_client::StaticResolver;

pub(crate) fn resolve_before_runtime(urls: &[&str]) -> Result<StaticResolver, String> {
    let mut resolver = StaticResolver::new();
    for address in urls {
        let url = Url::parse(address).map_err(|_| "invalid probe endpoint".to_owned())?;
        let Some(Host::Domain(hostname)) = url.host() else {
            continue;
        };
        if hostname == "localhost" {
            continue;
        }
        let port = url
            .port_or_known_default()
            .ok_or("probe endpoint has no port")?;
        let ips = (hostname, port)
            .to_socket_addrs()
            .map_err(|_| "probe hostname resolution failed".to_owned())?
            .map(|socket| socket.ip())
            .collect();
        resolver = resolver
            .with_host(hostname, ips)
            .map_err(|error| error.to_string())?;
    }
    Ok(resolver)
}
