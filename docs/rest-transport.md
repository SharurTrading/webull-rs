<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# REST transport ownership and performance

> Understand persistent HTTP/1.1 connection reuse, dispatch guarantees and measured local performance.

The `Client` owns a caller-polled signed REST transport. Build it once per
configured deployment and share its clones. The client implements the
connection ownership decision in [issue #8](https://github.com/SharurTrading/webull-rs/issues/8)
while preserving the dependency and retry contract in
[issue #2](https://github.com/SharurTrading/webull-rs/issues/2).

## At a glance

| Property | Contract |
| --- | --- |
| Idle connections | One raw TCP/TLS transport per constructed client, shared by its clones |
| Idle eligibility | 15 seconds from return to the idle slot, checked on checkout |
| Concurrent requests | Each admitted request takes exclusive ownership or establishes a connection on a cache miss |
| Socket isolation | Same configured REST origin, built client and Tokio runtime |
| Signed attempt | Fresh signature after connection preparation, one committed send |
| Retire | Incomplete flush, incomplete response, unexpected data, closure, cancellation or other uncertain transport state |
| Background work | The request future drives HTTP and socket I/O; no idle timer or driver task |

## Provider constraints

The [AU SDK environments](https://developer.webull.com.au/apis/docs/sdk/) place
trading and on-demand market data on the same HTTPS host in each environment.
The reviewed regional REST documentation publishes request budgets, including the
[AU trading limits](https://developer.webull.com.au/apis/docs/trade-api/overview/)
and [US rate limits](https://developer.webull.com/apis/docs/rate-limits/).
No reviewed REST reference specifies a numerical socket ceiling, product-family
connection allocation or idle timeout. The 15-second cutoff is local policy.
The independent [MQTT market data stream](market-data-streaming.md) and
[trade-event subscription](trade-events.md) retain their documented connection
and subscription constraints.

## Ownership and dispatch

A short mutex transfers the idle socket into the requesting future by value.
It is released before any asynchronous work. If the slot is empty or the
stored socket is expired, foreign-runtime or observably closed, the admitted
request may prepare a new connection. Overlapping calls can proceed in
parallel and use the existing [rate admission policy](rate-limits.md).
Idle eviction is lazy. Expiry controls reuse eligibility, and the client
closes a parked socket on replacement, checkout refusal or final-owner drop.

A request prepares its route, body and nonce, obtains the transport within the
earlier request and admission deadlines, and computes its timestamp and signature.
An expired admission permit is refunded before connection preparation or when
the earlier admission deadline interrupts preparation. The pre-send
checks revalidate authority and commit the permit to the current rate window.
One low-level Hyper `send_request` dispatches the signed request. Cancellation
or failure before commit refunds the uncommitted permit. Once committed,
failure or cancellation retains the admitted charge and any accepted evidence.
An unresolved order mutation remains ambiguous and the caller resolves it
through venue reads.

> [!IMPORTANT]
> A previously healthy socket can close between checkout and send. After
> admission commits, the client cannot infer that a mutation was unsent merely
> because its response failed. It never reconnects and replays that mutation.

A response's socket may return to the idle slot only after the full expected
HTTP request head and body have been written and flushed through the transport,
a self-delimited HTTP/1.1 response has been consumed completely, including its
final frames and trailers, and the dispatcher reports readiness with no
unprocessed read buffer. The client checks for unsolicited plaintext and
pending TLS writes before parking and checkout. The raw transport alone returns
to the cache and the per-request Hyper dispatcher is discarded. Uncertain reuse
eligibility never changes an accepted response. The pinned Hyper and Rustls
buffer boundary is documented in [SECURITY.md](../SECURITY.md).

## Verification and benchmarks

The deterministic tests in [rest_connection_reuse.rs](../tests/rest_connection_reuse.rs)
exercise same-socket requests and distinct signatures, idle ownership and
expiry, close directives, idle-peer closure, per-client/runtime isolation,
chunked framing and trailers, unsolicited data, concurrent exit requests,
precommit refusal, and canceled or lost mutation responses. Local TLS fixtures
verify actual same-connection reuse with certificate verification and prove the
signature timestamp follows TLS establishment. Additional private plain-TCP
fixtures exercise incomplete outgoing bodies and early-response retirement.
Normal CI uses no credentials.

The following explicitly invoked local timing workloads compare peer-requested
closure with one idle slot, without provider access or latency thresholds.

```sh
cargo test --release --test rest_connection_reuse --locked local_http_ -- --ignored --nocapture --test-threads=1
cargo test --release --lib --locked compare_fresh_and_warm_tls_transport -- --ignored --nocapture
```

Recorded release-profile samples on macOS arm64, Rust 1.100.1, 2026-12-18. Each
HTTP row issues 80 successful requests and each TLS row issues 64. The measured
throughput and latency depend on fixture scheduling and host load. They are
comparative local evidence.

| Transport | Overlap | Service delay | Mode | Connections | Requests/s | p50 (ms) | p95 (ms) | p99 (ms) |
| --- | ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| HTTP | 1 | 0 ms | Fresh | 80 | 3632 | 0.274 | 0.373 | 0.610 |
| HTTP | 1 | 0 ms | Warm | 1 | 10757 | 0.102 | 0.116 | 0.234 |
| HTTP | 4 | 0 ms | Fresh | 80 | 16530 | 0.189 | 0.253 | 0.305 |
| HTTP | 4 | 0 ms | Warm | 61 | 17747 | 0.162 | 0.205 | 0.239 |
| HTTP | 1 | 2 ms | Fresh | 80 | 248 | 4.093 | 4.378 | 4.568 |
| HTTP | 1 | 2 ms | Warm | 1 | 254 | 4.004 | 4.177 | 4.244 |
| HTTP | 4 | 2 ms | Fresh | 80 | 828 | 4.561 | 5.233 | 6.054 |
| HTTP | 4 | 2 ms | Warm | 61 | 898 | 4.206 | 4.831 | 5.033 |
| TLS | 1 | 2 ms | Fresh | 64 | 215 | 4.339 | 4.759 | 30.050 |
| TLS | 1 | 2 ms | Warm | 1 | 253 | 4.000 | 4.177 | 4.997 |
| TLS | 4 | 2 ms | Fresh | 64 | 731 | 5.156 | 5.740 | 6.670 |
| TLS | 4 | 2 ms | Warm | 49 | 833 | 4.048 | 5.452 | 5.678 |

Peak live connections were one in serial workloads and four with overlap.
The one-slot policy removes repeated setup for serial traffic and retains
one socket between overlapping batches. Improvement was largest in the serial
zero-delay HTTP workload. The results support the conservative initial cache
size, with further measurement before widening it.

The local mixed workload holds an ordinary request pending and services an exit
mutation over an independent eligible connection. It exercises an immediate
reserved permit and an exhausted 30 ms admission window. Each row is 20
samples with a 2 ms service delay. The admission measurement spans the exit
call to nonce acquisition after admission.

| Mode | Admission | Admission p50/p95/p99 (ms) | Exit p50/p95/p99 (ms) |
| --- | --- | --- | --- |
| Fresh | Immediate | 0.007/0.034/0.103 | 4.069/4.561/4.657 |
| Warm | Immediate | 0.019/0.025/0.025 | 4.013/4.174/4.178 |
| Fresh | Queued | 32.557/33.130/33.200 | 36.977/37.876/37.913 |
| Warm | Queued | 33.040/33.271/33.305 | 37.072/37.432/37.676 |

The stalled read remained outstanding until the exit completed in all samples.
The queued exit measurements are dominated by the rate window.

## Explicit read-only regional probe

The ignored configuration probe below requires operator-supplied local
credentials. It makes two signed configuration reads and compares connection
identity without printing addresses or credentials. On 2026-12-18, both AU
production reads succeeded, both transports were eligible for reuse, the
observed connection tuple was unchanged, and TLS negotiated `http/1.1`.
This establishes observed AU configuration-endpoint reuse. Other deployments
and live order execution retain their existing verification status.

```sh
cargo test --lib --features live-tests --locked live_au_configuration_connection_reuse -- --ignored --nocapture
```
