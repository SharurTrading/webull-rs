<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# AU stock order HTTP contract

The AU [Trading API overview][overview] and [Stock Trading][stock] pages list
normal orders for stocks and ETFs on the US market. The `trading_orders` module
binds all seven listed HTTP order operations. This is provider-native transport
and evidence. Trading policy, order intent, positions, and reconciliation belong
to the consuming platform. Scope and wire evidence were checked on 2026-12-18.

| AU reference | Method and relative path | Client method | Admission |
| --- | --- | --- | --- |
| [Preview][preview] | `POST /trading/orders/preview` | `preview_order` | Order preview |
| [Place][place] | `POST /trading/orders/place` | `place_order` | Order mutation, caller chooses ordinary or exit |
| [Replace][replace] | `POST /trading/orders/replace` | `replace_order` | Order mutation, caller chooses ordinary or exit |
| [Cancel][cancel] | `POST /trading/orders/cancel` | `cancel_order` | Order mutation, exit |
| [History][history] | `GET /trading/orders/historical-orders/list` | `order_history` | Order query |
| [Open][open] | `GET /trading/orders/open-orders/list` | `open_orders` | Order query |
| [Detail][detail] | `GET /trading/orders/get` | `order_detail` | Order query |

Current AU references default the version header to `v3`. The signed transport
uses the same compact JSON bytes for the body hash and the transmitted body.
It also supplies the static `category: US_EQUITY` header on place requests,
which the [pinned official v3 SDK implementation][sdk-place] adds from `US`
market and `EQUITY` instrument type. The generated AU route reference omits
that routing header. The header is specific to this order shape; it does not
provide a customizable product escape hatch.

## Requests and validation

Every order body has one explicit account and caller-assigned `client_order_id`
with 1–32 ASCII letters, digits, hyphens or underscores. The caller must
maintain order ID uniqueness within the account. The client does not generate
identities. Native replace and cancel require the original API-placed order ID
as documented by the AU route references and the [2026-10-31 changelog entry][changelog].

- Preview and place encode one item in `new_orders` with `combo_type: NORMAL`,
  `instrument_type: EQUITY`, and `market: US`. No multi-order or combo entry
  is exposed.
- `OrderKind` encodes `MARKET`, `LIMIT`, `STOP_LOSS`, or `STOP_LOSS_LIMIT`.
  Price-bearing variants include the required positive exact prices; market
  orders omit both price fields.
- `OrderSize` encodes `entrust_type: QTY` with a positive exact decimal
  `quantity`, or `entrust_type: AMOUNT` with positive exact decimal
  `total_cash_amount`. The AU preview reference explicitly lists both entrust
  types, but omits the cash amount property that place documents. The official
  SDK passes the same `new_orders` object structure through to preview without
  suppressing fields. The client preserves the amount field with AMOUNT for
  preview as well as place; the provider decides acceptance.
- `OrderSide` accepts the documented route enum `BUY`, `SELL`, `SHORT`.
  `OrderTradingSession` preserves `CORE`, `ALL`, `NIGHT`, and `ALL_DAY`.
  `TimeInForce` preserves `DAY` and `GTC`. Both fractional and short orders
  depend on account permissions. The AU references provide enums and field
  requirements, but no complete per-session/side/sizing/type compatibility
  table; the client enforces the evidenced shape and preserves caller intent
  without inventing eligibility rules.
- Replace encodes exactly one `modify_orders` item with the original client ID
  and selected `quantity`, `limit_price`, and/or `stop_price` fields. At least
  one change is required. The caller owns evidence of the existing order type
  and remaining state. Cancel contains the account ID and original client ID.
- History includes optional start time, end time and pagination key. The wire
  format is UTC `yyyy-MM-dd'T'HH:mm:ss.SSS'Z'`; timestamps that cannot be encoded
  exactly at millisecond precision and reversed ranges are rejected locally.
  Omitted bounds retain provider defaults (last seven days; maximum look-back
  six months). Venue time governs the look-back period. Open orders also
  accept the opaque cursor; detail reads use the caller ID. Each cursor is
  passed back without token transformation.

## Mutation evidence and cancellation

Place, replace and cancel have the same documented response object containing
`client_order_id` and `order_id`. Only a fully decoded HTTP 200 with both valid
identities and a matching caller ID produces `OrderAcknowledgment`. This is
request acceptance evidence. It does not establish filled, canceled, or
replaced order state. Native replace modifies one existing order and returns
one acknowledgment; the AU contract does not define separate cancel and
replacement legs for this route. The client preserves the native response
without inventing leg results.

All other outcomes return `OrderMutationError`, retaining the originally
requested account and client ID, observed valid partial/mismatched identifiers,
and the typed underlying transport or HTTP failure. Acknowledgments must be
named-field JSON objects; positional arrays do not establish order identity.
Duplicate identity fields retain all valid observed values in duplicate
collections alongside independently valid fields, without granting duplicate
values authority. Complete non-200 responses also retain any independently
valid identities and error-code evidence. A body decode state distinguishes
an unavailable body from a malformed object and verified field absence. The
mutation disposition is one of:

- `Unsent` – a local failure, auth refusal, expired token, refused admission, or
  pre-request resolution/connection failure. Failed connection preparation
  refunds uncommitted admission.
- `Rejected` – complete HTTP 401 `UNAUTHORIZED` or HTTP 417
  `OPENAPI_NO_NIGHT_TRADING_TIME`. These exact status/code pairs are
  documented in all three mutation route references. The code must be the
  unambiguous canonical `error_code` on a complete object with both identity
  fields absent. Fallback code aliases, conflicting or duplicate codes, and
  present-but-malformed or partial identities do not establish rejection.
  Unrecognized codes and unsupported status/code combinations remain ambiguous.
- `PartialAcknowledgment` – only one valid matching identity field was
  observed in a nominally successful response, with insufficient evidence
  to accept the full response. It does not claim that the order was partially
  filled or that an independent mutation leg succeeded.
- `Ambiguous` – a response-header or body failure, timeout, disconnect,
  unsupported success status, 5xx, unknown venue code, conflicting client ID,
  or otherwise malformed acknowledgment. The order may have reached Webull.

None of the mutation methods retry, including after a 5xx, response truncation,
identity failure or timeout. Resolve uncertainty using the original account
and client ID with order history, open order or detail reads. Cancel is always
exit-admitted. Place and replace accept explicit `OrderAdmission::Exit` only
for requests the caller has classified as exit-critical using its position
state. The library cannot infer this from order side. Dropping a future stops
local work; a submitted order may remain active at the venue.

## Read models

Preview estimates, listing and detail envelopes, order records, and nested
commission and fee breakdowns require named-field JSON objects. Order listing
responses preserve source row order and the optional pagination cursor. A `NORMAL` envelope must contain exactly one
order and agree with the nested client order identity; any missing or conflicting
required field yields a typed decode failure. The [AU December changelog][changelog]
removed `total_quantity` as a requirement for the two listing routes, so it
remains optional there. Order detail still requires that field and `entrust_type`.
The detail response also retains optional commission and fee breakdowns.
Order prices, share quantities, amounts, fees and commissions are exact decimal
strings; numeric JSON values and unrepresentable values are refused. A future
status is retained as explicit unknown evidence rather than interpreted as a
fill or rejection. The documented `CANCELED` spelling is preserved.

## Verification

`tests/trading_orders.rs` contains only synthetic loopback cases for every
listed route. These exercise all four order kinds, fractional quantity and
cash amount bodies, session and identity evidence, price and amount constraints,
reservation admission, unknown and definitive failure codes, partial and
mismatched acknowledgments, cursor pagination, and invalid response records.
Raw loopback sockets reproduce delayed, disconnected and truncated mutation
responses. Demo execution validation remains deferred at operator direction
and is tracked in [issue #3](https://github.com/SharurTrading/webull-rs/issues/3).

[overview]: https://developer.webull.com.au/apis/docs/trade-api/overview.md
[stock]: https://developer.webull.com.au/apis/docs/trade-api/stock.md
[preview]: https://developer.webull.com.au/apis/docs/reference/common-order-preview.md
[place]: https://developer.webull.com.au/apis/docs/reference/common-order-place.md
[replace]: https://developer.webull.com.au/apis/docs/reference/common-order-replace.md
[cancel]: https://developer.webull.com.au/apis/docs/reference/common-order-cancel.md
[history]: https://developer.webull.com.au/apis/docs/reference/order-history.md
[open]: https://developer.webull.com.au/apis/docs/reference/order-open.md
[detail]: https://developer.webull.com.au/apis/docs/reference/order-detail.md
[changelog]: https://developer.webull.com.au/apis/docs/changelog.md
[sdk-place]: https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/trade/request/v3/place_order_request.py#L34-L56
