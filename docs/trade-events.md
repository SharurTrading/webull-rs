<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Regional US equity trade event subscriptions

> Reference the regional gRPC and SSE order event protocols and lifecycle contract.

The `trade_events` module implements both order-status channels in the AU
[Subscribe Trade Events reference](https://developer.webull.com.au/apis/docs/reference/custom/subscribe-trade-events/)
and the corresponding references for the other 11 regional deployments.
Both transports deliver the same provider-native US stock/ETF order event model,
with regional field differences preserved.

## Protocol contract

- The regional production or test host is selected by
  `TradeEventEndpoint::for_region`. The AU production host is `events-api.webull.com.au` and the test host
  is `au-events-api.uat.webullbroker.com`, using secure HTTP/2 with TLS ALPN
  `h2`. Plain HTTP/2 is limited to exact synthetic loopback fixtures.
- The SSE `POST /subscribe/sse` request sends compact JSON with `subscribeType`
  set to 1 (order events), millisecond `timestamp`, and nonempty distinct
  `accounts`. The exact encoded body is bounded by the documented 1 MB limit.
- The gRPC `POST /grpc.trade.event.EventService/Subscribe` request uses the
  official SDK protobuf service and request field tags. The application type
  is 1, timestamp is milliseconds and accounts are repeated strings. It uses
  uncompressed gRPC framing and accepts uncompressed response messages.
- Both channels sign the serialized request body with the pathless event
  signature composer in the official SDK at commit
  `ff267fa6e30bda1ca10f89bb3014356d1d33f942`. The gRPC five-byte message
  envelope is not part of the signed body. SSE adds the documented request ID,
  `Content-Type: application/json`, and `Accept: text/event-stream`; gRPC sends
  `application/grpc` and `TE: trailers`. The app secret is never transmitted.
  The default signature is HMAC-SHA256. Hong Kong legacy compatibility is
  available through an explicit `SignatureAlgorithm::HmacSha1Legacy` setting;
  the event composers apply the selected algorithm to their event-specific
  pathless signing form. The Hong Kong SSE reference delegates signing to the
  HTTP authentication contract, whose legacy reference describes SHA1/MD5.
- One application key may have one active subscription across both channels.
  The process lease uses a one-way key fingerprint, holds until locally closed
  and its accepted prefix and terminal result have drained, and honors provider
  `Retry-After` header evidence even when the response body is unreadable or
  the caller cancels while it is pending.

The SDK's default subscription mask also includes other event categories. This
client requests only the documented in-scope order events (`1`) and accepts
business event type `1024`. Unexpected event types explicitly terminate the
local stream. It supports the listed partial/final fills and place, modify,
and cancel outcome scenes, including `CANCELLED` and the explicit regional
`WORKING` status reported by the Mexico event examples. Unknown future status and scene
text is retained redacted without assigning it a business outcome. Account
attribution is checked against the caller's selected accounts.

Financial values are parsed from exact text. The AU event examples use `0E-10`
for zero fill fields. Scientific notation is decoded by exact mantissa parsing
and checked exponent conversion, with no intermediate floating point or
rounding. A present invalid or unrepresentable value fails decoding. Provider
fill timestamps use ISO 8601 offsets; the envelope time is Unix milliseconds.

The JP, SG, TH and EU order-event examples omit `order_id` and report
`client_order_id` and event `request_id` rather than a separate order identity.
Their non-fill examples also omit `filled_price`, as do the US and BR
non-fill examples. Both fields are retained as optional evidence, but the
selected regional dialect validates documented absence. The AU dialect still
requires both fields, and all dialects require a reported price for a filled
scene. Missing values are never synthesized from request IDs or as zero.

SSE processing accepts the documented JSON envelope and nested JSON object
payload, with standard LF, CRLF, and bare CR framing and fragmented transport
chunks. gRPC processing retains message boundaries across HTTP/2 frames and
verifies the final gRPC status trailer. Provider controls, status codes, HTTP
request IDs, retry timing, and redacted error evidence are explicit outcomes.
Malformed and unknown event errors retain independently validated metadata from
a decoded envelope, including any explicitly supplied numeric event type.
A trailers-only gRPC status retains the observed HTTP status, header
request ID and retry timing, and applies the retry cooldown when those headers
arrive. The AU reference does not specify additional gRPC trailer fields. If
the server supplies a request ID or `Retry-After` in final trailers, the client
retains those observations separately from initial headers and applies the
trailer cooldown when the trailers are received. This also applies to final
trailers received while reading a non-success HTTP response; the original HTTP
status and body decoding outcome are preserved.

## Ownership and continuity

`Client::subscribe_trade_events` returns a caller-owned generation after the
initial HTTP connection is established. A positive provider subscription event
must be observed for confirmed status. Repeatedly poll `next_event` to drive
HTTP/2 controls and delivery. The library starts no transport or resolver task;
there is no detached task to join. The caller owns runtime and hostname
resolution. `shutdown` cancels the local stream and closes its socket, retaining
all accepted events for subsequent draining. Local closure does not establish
remote acknowledgment of the release.

The client never retries, reconnects or resubscribes. Each event retains its
source generation, selected channel, local acceptance sequence, envelope
metadata, and provider payload. The provider documents no replay cursor or
per-record sequence for these channels. The local queue is unbounded by count
and exposes depth, oldest-item age, accepted count and delivered count.
Transport loss, malformed records, server expiration and terminal controls
are reported after the accepted prefix. Ordinary silence alone is not a venue
loss signal.

## HTTP/2 dependency evidence and local trace ownership

The pinned `h2` 0.4.21 dependency provides HTTP/2 framing without spawning a
connection task. Its `frame/go_away.rs` lines 85–95 include peer-controlled
`debug_data` bytes in `Debug`; `codec/framed_read.rs` line 450 and
`proto/connection.rs` line 622 log frame formatting. Its stream-reference
Drop also emits traces. The client therefore scopes a no-op tracing dispatch
around every H2 operation, future poll and owner destruction. This does not
modify the host's global tracing subscriber. The connection is owned and polled
inline, with no unowned task and no automatic retry path. Sensitive request
headers use owner-backed zeroizing storage and are marked never-indexed;
encoded request and decoded frame storage is zeroizing.

The pinned `tracing` 0.1.45 production feature graph enables `std` via H2 and
this crate. Development `httpmock` also selects `log` and attributes, but not
`log-always`. `tracing-core` 0.1.37 `dispatcher.rs` lines 841–849 marks scoped
subscriber installation, suppressing tracing's ordinary `log` fallback.
The `log-always` feature of `tracing` 0.1.45 `macros.rs` at line 3301 bypasses
that dispatch and would independently forward sensitive dependency diagnostics
to the process logger. Consumer builds must keep that feature disabled under
`WB-SECRET-01`. This feature and the dependency's codec-owned HPACK/TLS/JSON
intermediate buffers are recorded in the internal transport decision
[#2](https://github.com/SharurTrading/webull-rs/issues/2). The crate guarantees
zeroization of its owned protocol payload storage. Intermediate allocations in
external crypto, HTTP/2 and JSON implementations remain dependency-owned.

## Verification

Synthetic local HTTP/2 fixtures exercise both channels for every regional
dialect, and independently pin exact SDK-derived signature
vectors and request paths/bodies for both channels, nested JSON and protobuf
framing, ordered generation delivery, control and gRPC trailer failures,
cross-channel application-key leasing, header-time retry cooldown and
cancellation while the HTTP error body stalls. They also cover retained
envelope metadata after a malformed or unknown event, the cooldown and
correlation evidence of a trailers-only gRPC status, and independent evidence
in initial response headers and final trailers on HTTP 200 and HTTP 429. A
capturing tracing subscriber
fixture sends a peer GOAWAY carrying synthetic sensitive debug bytes and
verifies no H2 trace reaches the consumer. No live trade-event subscriptions
or execution operations are included in normal tests. The [demo checks](trading-orders.md#demo-verification)
confirmed AU gRPC fills and a cancellation. The AU SSE test endpoint returned
HTTP 404. Further verification is tracked in
[issue #3](https://github.com/SharurTrading/webull-rs/issues/3).

## Sources

- [AU Subscribe Trade Events](https://developer.webull.com.au/apis/docs/reference/custom/subscribe-trade-events/)
- [US Subscribe Trade Events](https://developer.webull.com/apis/docs/reference/custom/subscribe-trade-events.md)
- [HK Subscribe Trade Events](https://developer.webull.hk/apis/docs/reference/custom/subscribe-trade-events.md)
- [JP Subscribe Trade Events](https://developer.webull.co.jp/apis/docs/reference/custom/subscribe-trade-events.md)
- [SG Subscribe Trade Events](https://developer.webull.com.sg/apis/docs/reference/custom/subscribe-trade-events.md)
- [TH Subscribe Trade Events](https://developer.webull.co.th/apis/docs/reference/custom/subscribe-trade-events.md)
- [MY Subscribe Trade Events](https://developer.webull.com.my/apis/docs/reference/custom/subscribe-trade-events.md)
- [UK Subscribe Trade Events](https://developer.webull-uk.com/apis/docs/reference/custom/subscribe-trade-events.md)
- [BR Subscribe Trade Events](https://developer.webull.com.br/apis/docs/reference/custom/subscribe-trade-events.md)
- [MX Subscribe Trade Events](https://developer.webull.com.mx/apis/docs/reference/custom/subscribe-trade-events.md)
- [ZA Subscribe Trade Events](https://developer.webull.co.za/apis/docs/reference/custom/subscribe-trade-events.md)
- [EU Subscribe Trade Events](https://developer.webull.eu/apis/docs/reference/custom/subscribe-trade-events.md)
- [Official SDK event gRPC signature composer](https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/trade/events/signature_composer.py)
- [Official SDK SSE signature composer](https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/core/sse/signature_composer.py)
- [Official SDK event protobuf service](https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/trade/events/events.proto)
- [SSE event stream interpretation](https://html.spec.whatwg.org/multipage/server-sent-events.html#parsing-an-event-stream)
- [gRPC HTTP/2 protocol](https://github.com/grpc/grpc/blob/master/doc/PROTOCOL-HTTP2.md)
- [h2 0.4.21 GOAWAY debug evidence](https://docs.rs/crate/h2/0.4.21/source/src/frame/go_away.rs)
- [h2 0.4.21 received frame tracing](https://docs.rs/crate/h2/0.4.21/source/src/codec/framed_read.rs)
- [tracing 0.1.45 feature-dependent log forwarding](https://docs.rs/crate/tracing/0.1.45/source/src/macros.rs)
