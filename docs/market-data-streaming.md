<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Stock market-data streaming

> Understand regional secure MQTT subscriptions, event delivery and socket ownership.

The `market_stream` module covers the AU-listed US stock and ETF MQTT 3.1.1 channels
`quote`, `snapshot`, `tick`, `notice`, and `echo`, over the documented secure
regional WebSocket endpoints. Plain remote TCP is excluded by `WB-SECRET-01`.
Plain WebSocket is permitted for exact loopback fixture hosts only. The subscription permissions
(Nasdaq Basic, TotalView, and separately enabled overnight data) remain with the
caller.

## Connection and subscription contract

- Built-in REST clients select the market-stream endpoint for their region and
  environment. See the [regional service endpoints](product-scope.md#regional-service-endpoints)
  for the documented host matrix and sources. Custom REST endpoints require an
  explicit validated WebSocket endpoint through `connect_market_stream_at`.
  Region-less custom endpoints retain AU request validation. Explicitly
  region-tagged custom endpoints select that region's request validation.
- Connections select the MQTT WebSocket subprotocol, use MQTT level 4, clean
  session, a newly generated session ID, the app key as the username, and a
  fixed non-secret password. The REST app secret is never sent. TLS verification
  uses public roots and ignores ambient proxies.
- The documented application-key limit is five connections. Origin-shared
  process admission accounts for active connections and the approximately
  one-minute server retention period after attempted sessions. Error code 105
  installs a one-minute connection cooldown. Unknown CONNACK codes retain
  their numeric value.
- `MarketStream::subscribe`, `unsubscribe`, and `unsubscribe_all` call the
  documented signed HTTP v3 operations with the connection's session ID.
  Subscribe includes the string `grab`, optional string `depth`, and optional
  boolean `overnight_required`; selective unsubscribe identifies its category,
  symbols and types. Unsubscribe-all omits the selection fields as the official
  SDK permits. The EU [Subscribe](https://developer.webull.eu/apis/docs/reference/subscribe.md)
  and [Unsubscribe](https://developer.webull.eu/apis/docs/reference/unsubscribe.md)
  request enums include `US_STOCK` only; ETF requests are refused locally for
  those operations. All twelve stock-stream references define the same three
  stock/ETF data types and US-stock-only overnight flag. Other local-market or
  product categories are outside the AU-listed product ceiling. The HTTP
  subscription budgets follow [regional rate defaults](rate-limits.md); MQTT
  protocol control traffic has no published numeric budget.

## Delivery and lifecycle

`Client::connect_market_stream` returns a caller-owned socket generation. Poll
`MarketStream::next_event` continuously to drive the connection. A subscription
operation also polls the socket while awaiting the signed HTTP result. The
client creates no background task and does not automatically reconnect, retry
subscriptions, or infer sequence continuity. The MQTT session ID identifies
that generation; its local record counter measures accepted ingress progress,
not a provider sequence number.

Only one signed subscription control may be outstanding on a generation.
Canceling the caller's future retains its original HTTP exchange and outcome.
`next_event` continues to drive that exchange while delivering market records.
Call `MarketStream::resolve_control` to retrieve the retained result with its
operation and session ID. Until it is observed, further controls return
`ControlPending` before sending. An ambiguous HTTP result, including a timeout
after dispatch or an unknown server error, seals that generation against new
controls and preserves the underlying error. The caller may still drain its
records and shut it down. Only documented definitive rejection evidence or a
proven unsent refusal permits further controls. Socket closure or a shutdown
request revokes unsent control authority and refunds uncommitted rate admission.
Already-dispatched controls retain their HTTP result even if the socket is lost.

Every accepted record is retained in source order. The queue is not capacity
limited, and diagnostics report its depth, oldest-item age, accepted count and
delivered count. A terminal failure is explicit after the accepted prefix
has drained. The provider's notice drop counter is evidence of remote loss;
local queue age alone is not. Market records preserve the provider topic, the
MQTT retained and duplicate flags, and delivery QoS. The order-book topic has
no documented full/delta flag; the separate snapshot topic remains distinct.

The transport responds to WebSocket pings and handles MQTT acknowledgement
and keepalive packets. It advertises a 60-second MQTT keepalive and sends
PINGREQ after 30 seconds without control traffic, allowing 30 seconds for a
PINGRESP. These timers are client policy within the 60-second advertised MQTT
keepalive, not an inferred provider outage threshold. Silence without a
failed heartbeat does not itself prove disconnect.

`MarketStream::shutdown` completes any retained signed control, then sends MQTT
DISCONNECT and a WebSocket Close. It waits up to 30 seconds for the peer's
Close after the controls are sent, retaining market records that arrive before
the peer's Close and delivering them through `next_event`. A valid peer Close
without a status code remains distinct from abrupt transport loss. An incomplete
closing handshake or an earlier unresolved ambiguous subscription is reported
as a typed error. A retained control outcome remains available after shutdown.

The four common stock-feed protobuf message definitions are identical in all
twelve reviewed regional streaming pages. Financial strings
are parsed with exact `Decimal` conversion; invalid present values and missing
required identities fail explicitly. The official Python SDK explains the
millisecond Basic timestamp, optional `trading_session` field and optional
snapshot scalars. The tick's trade-time string is preserved because the
streaming protobuf reference does not specify its format. Unknown provider
notice text is stored in a redacted wrapper.

## Verification

Synthetic local fixtures exercise WebSocket negotiation, MQTT CONNECT and
CONNACK, signed subscription/unsubscription bodies, fragmented frames,
WebSocket control interleaving, MQTT QoS acknowledgements, buffered delivery
and orderly shutdown, malformed precise values, explicit heartbeat timeout
using controlled time, canceled signed controls and late result attribution,
control refusal after ambiguity or closure, and connection-limit cooldown.
The synthetic fixtures include regional validation for EU stock-only subscribe
and unsubscribe. On 2026-12-18 the AU
read-only probe observed quote, snapshot and tick events and successfully
unsubscribed, drained and shut down its streaming connection.

## Sources

- [AU Data Streaming API](https://developer.webull.com.au/apis/docs/market-data-api/data-streaming-api/)
- [AU Subscribe](https://developer.webull.com.au/apis/docs/reference/subscribe/)
- [AU Unsubscribe](https://developer.webull.com.au/apis/docs/reference/unsubscribe/)
- [AU Market Data FAQ](https://developer.webull.com.au/apis/docs/market-data-api/faq/)
- [Official Python SDK](https://github.com/webull-inc/webull-openapi-python-sdk/tree/main/webull/data)
- [MQTT 3.1.1 protocol](https://docs.oasis-open.org/mqtt/mqtt/v3.1.1/os/mqtt-v3.1.1-os.html)
- [RFC 6455 WebSocket framing](https://www.rfc-editor.org/rfc/rfc6455)
