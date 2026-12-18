<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Security

> Report vulnerabilities and understand the client's credential, transport and dependency boundaries.

Report vulnerabilities through [GitHub private vulnerability reporting](https://github.com/SharurTrading/webull-rs/security/advisories/new).

> [!WARNING]
> Do not post credentials, signing material, signed URLs, account identities,
> or raw provider captures in public issues.

Callers acquire and store credentials. The library never reads environment variables
or credential files. Production token persistence belongs to the consumer. An
explicitly invoked local test example may opt into an ignored mode-0600 token
cache using `WEBULL_TEST_TOKEN_CACHE=1`. Ordinary tests and CI never use it.
Credentials and sensitive provider strings use zeroizing storage
and redact `Debug`. Explicit access/serialization can reveal their contents and must
not be logged. Ordinary financial DTOs contain private account data; their debug
representation is not a safe logging format.

TLS uses an explicit Rustls provider and trusted roots. Insecure URLs are refused
except exact loopback fixture hosts; URL credentials, query strings, and fragments
in endpoint configuration are refused. Ambient proxies, automatic redirects, and
mutation retries are disabled. Transport dependency logging is audited to avoid raw
handshake, frame, or request logging. Errors retain safe operation evidence, not
sensitive URLs or raw bodies. Re-audit transport dependencies when changing versions.

## Audited dependency boundary

The operator delegated the dependency-boundary decision to `gpt-6.3-astra` in
the review of [issue #2](https://github.com/SharurTrading/webull-rs/issues/2).
The decision permits transient plaintext in protocol and parser buffers owned
by audited dependencies. The client zeroizes controlled credentials, signature
strings and output tags, request body storage, sensitive header allocations and
owned response buffers, including old allocations during growth. Dependency
buffers are not persisted or deliberately logged. This boundary does not
authorize an implicit task, retry, credential cache, or plaintext trace.

The reviewed lockfile resolves the following relevant packages.

| Dependency | Reviewed version | Ownership and review scope |
| --- | --- | --- |
| `hyper` | 1.13.1 | Low-level HTTP/1 driver polled by the request future; intermediate header and body framing. |
| `h2` | 0.4.21 | Caller-polled HTTP/2 connection and HPACK framing; sensitive metadata marked sensitive. |
| `rustls` | 0.23.49 | TLS record plaintext and cryptographic state; explicit roots and provider. |
| `tokio-rustls` | 0.26.6 | TLS I/O adapter driven by the request or stream owner. |
| `serde_json` | 1.0.157 | Escaped JSON string parsing scratch space; mixed order pages borrow raw row slices only during classification inside the zeroizing response buffer. No raw parse errors or raw rows are exposed. |
| `aws-lc-rs` | 1.20.0 | HMAC key state; caller-provided zeroizing output buffer. |
| `md-5` / `digest` / `block-buffer` | 0.11.0 / 0.11.3 / 0.12.2 | Explicit Hong Kong legacy body digest; enabled `zeroize` wipes digest state and buffered input on drop, with caller-owned zeroizing digest output. |
| `bytes` / `http` | 1.12.2 / 1.6.0 | Owner-backed request bytes and sensitive header storage. |
| `tokio` | 1.54.2 | Numeric socket connection and timers; no implicit hostname resolution. |
| `tracing` | 0.1.45 | Scoped no-subscriber dispatch for dependency HTTP/2 diagnostics. |

REST connection reuse preserves the dependency boundary from issue #2. The
idle slot retains only the established TCP/TLS transport after the signed
request has fully flushed, the complete self-delimited response has been
consumed, the HTTP/1 dispatcher is ready for another exchange, and its read
buffer is empty. Each checkout constructs a fresh Hyper dispatcher and request
body. The idle slot retains no crate-owned HTTP driver, request header/body
owners or response DTOs. Rustls retains its cryptographic state and permitted
dependency-owned protocol buffers.

The pinned [`ChunkVecBuffer::consume` implementation](https://docs.rs/crate/rustls/0.23.49/source/src/vecbuf.rs)
discards fully consumed plaintext chunks. The
[`process_new_packets` deframer path](https://docs.rs/crate/rustls/0.23.49/source/src/conn.rs)
can decrypt records in place, and
[`DeframerVecBuffer` discard](https://docs.rs/crate/rustls/0.23.49/source/src/msgs/deframer/buffers.rs)
adjusts the used extent or moves remaining bytes without wiping the consumed
storage. Logically consumed plaintext fragments may therefore remain in pinned
Rustls-owned scratch until overwritten or released, including while the socket
is parked beyond its lazy eligibility cutoff. This is covered by the existing
audited dependency-owned buffer boundary. The cache never persists such buffers
or exports them. The
[`tokio-rustls` flush implementation](https://docs.rs/crate/tokio-rustls/0.26.6/source/src/common/mod.rs)
drains pending TLS writes before completing its underlying I/O flush. The client
also observes the complete HTTP request length and polls a TLS-aware read
into zeroizing scratch storage before parking and checkout, without registering
a caller task's waker. Exhausted cooperative I/O budget, pending TLS writes,
unexpected readable application data, EOF or errors make the socket ineligible.
The transport is isolated to the original client and Tokio runtime. There is
no driver task or background idle cleanup. See the
[REST transport guide](docs/rest-transport.md) and the architecture decision in
[issue #8](https://github.com/SharurTrading/webull-rs/issues/8).

The [Hong Kong Signature reference](https://developer.webull.hk/apis/docs/authentication/signature.md)
documents a legacy HMAC-SHA1 signature over the MD5 body digest, while the
current official SDK selects HMAC-SHA256 across regions. The client defaults
to SHA256 for all regions. An explicitly HK-qualified deployment may select
`SignatureAlgorithm::HmacSha1Legacy` where the provider requires that dialect.
The algorithm is fixed at build time; a failed request never triggers another
algorithm or an automatic retry. The new dependency's pinned
[`Md5Core` drop implementation](https://docs.rs/crate/md-5/0.11.0/source/src/block_api.rs)
and [`BlockBuffer` drop implementation](https://docs.rs/crate/block-buffer/0.12.2/source/src/lib.rs)
are enabled through `md-5`'s `zeroize` feature. Transient digest compression
buffers are dependency-owned under the audited boundary.

`h2` 0.4.21 can include peer-supplied GOAWAY debug data in frame diagnostics.
The HTTP/2 owner disables these dependency diagnostics within its scoped
operations. The audited production tracing feature set enables `std` and does
not enable `log-always`. Consumer feature unification with `tracing/log-always`
is outside this audited configuration because it can emit unconditional `log`
events independently of the scoped tracing dispatch. A consumer requesting
that feature must resolve the logging behavior through dependency review
before using the trade-event channels.

Check the actual resolved feature graph when updating any dependency or changing
consumer feature unification. Review tracing and logging call sites, internal
buffer retention and teardown, sensitive header handling, crypto buffer ownership,
and retry/task behavior. An update or unification that can expose signing material
or introduces a detached task requires renewed review under `PROC-DEP-DECIDE`.
Relevant source evidence and the final disposition are maintained in issue #2.

Hostname resolution is caller-owned through `AddressResolver`. A static mapping
or caller-owned asynchronous resolver supplies numeric addresses; the client
preserves the URL authority for TLS SNI, peer verification, and HTTP Host. Exact
loopback and numeric addresses require no resolver. No blocking OS DNS work runs
inside the client-owned connection future.

Consumers own socket driver tasks and must close/drain/join them. Dropping or
aborting a driver is not orderly retirement. Actual transport loss is explicit;
unresolved mutation outcomes require venue reads before further action. Only synthetic
fixtures belong in this repository. Credentialed tests and trading operations require
explicit operator authorization; ordinary CI has neither.
