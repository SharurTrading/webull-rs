<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Regional US equity HTTP contract

> Reference the regional account, instrument and stock order routes and execution evidence.

The AU [Trading API overview][overview] and [Stock Trading][stock] pages list
normal orders for stocks and ETFs on the US market. The AU product family is
the coverage ceiling, and all 12 regional trading API references expose the
same seven order paths and four in-scope order kinds for US equities. The
`trading_orders` module binds those operations across regional deployments.
HK also documents a [separate execution history](#hong-kong-execution-history).
This is provider-native transport
and evidence. Trading policy, order intent, positions, and reconciliation belong
to the consuming platform. Scope and wire evidence were checked on 2026-12-18.

| Regional reference | Method and relative path | Client method | Admission |
| --- | --- | --- | --- |
| [Preview][preview] | `POST /trading/orders/preview` | `preview_order` | Order preview |
| [Place][place] | `POST /trading/orders/place` | `place_order`, `place_order_if` | Order mutation, caller chooses ordinary or exit |
| [Replace][replace] | `POST /trading/orders/replace` | `replace_order`, `replace_order_if` | Order mutation, caller chooses ordinary or exit |
| [Cancel][cancel] | `POST /trading/orders/cancel` | `cancel_order` | Order mutation, exit |
| [History][history] | `GET /trading/orders/historical-orders/list` | `order_history` | Order query |
| [Open][open] | `GET /trading/orders/open-orders/list` | `open_orders` | Order query |
| [Detail][detail] | `GET /trading/orders/get` | `order_detail` | Order query |
| [HK executions][hk-executions] | `GET /trading/orders/executions/list` | `order_executions` | Order query |

Current AU references default the version header to `v3`. The signed transport
uses the same compact JSON bytes for the body hash and the transmitted body.
It also supplies the static `category: US_EQUITY` header on place requests,
which the [pinned official v3 SDK implementation][sdk-place] adds from `US`
market and `EQUITY` instrument type. The generated AU route reference omits
that routing header. The header is specific to this order shape; it does not
provide a customizable product escape hatch.

## Regional capability and wire differences

The supported product is US stocks/ETFs on each documented regional deployment.
Account entitlements still determine acceptance. For explicit regional custom URLs
use `Endpoints::custom_for_region`. Existing unclassified custom endpoints retain
the AU order dialect.

| Region and official trading overview | US equity mutation settings | Read evidence |
| --- | --- | --- |
| [AU][au-overview] | All four session values, documented sides | `place_time`, `filled_time`, `CANCELED` |
| [US][us-overview] | Same four order kinds; extended hours supported | `place_time_at`, `filled_time_at`, `CANCELLED`; listing sizing required |
| [HK][hk-overview] | Same four order kinds and US stock session values | `place_time_at`, `filled_time_at`; optional preview fee detail |
| [JP][jp-overview] | Required explicit account tax type; optional purchase currency | `place_time_at`, `filled_time_at`; account tax type |
| [SG][sg-overview] | Same four order kinds and session values | `place_time`, `filled_time` |
| [TH][th-overview] | BUY and SELL only; same four session values | `place_time`, `filled_time` |
| [MY][my-overview] | CORE only | `place_time`, `filled_time` |
| [UK][uk-overview] | BUY and SELL, CORE only | `place_time`, `filled_time` |
| [BR][br-overview] | CORE only | `place_time`, `filled_time`, `CANCELLED` |
| [MX][mx-overview] | CORE only | `place_time`, `filled_time`, `CANCELLED` |
| [ZA][za-overview] | Same four order kinds and session values | `place_time`, `filled_time` |
| [EU][eu-overview] | BUY and SELL; CORE and ALL | `place_time`, `filled_time` |

BR, MX, MY and UK product feature matrices explicitly mark extended hours
unavailable, whereas their generated place/preview enums include extended
session values. The client follows the product capability matrices for
submissions until the provider resolves that discrepancy. TH, UK and EU
place/preview route enums limit side to BUY/SELL. EU and UK route schemas omit
NIGHT/ALL_DAY. The US and HK references list additional order durations, and
HK provides legacy session spellings Y/N; these are retained as read evidence.
Submissions remain limited to DAY/GTC and the AU-supported US equity session
values. Regional capability validation occurs before rate admission and send.

Japan's [Place][jp-place] and [Preview][jp-preview] references require
`account_tax_type` (GENERAL or SPECIFIC), including US stock orders as shown by
the [JP stock example][jp-stock]. Use `NewOrder::with_japan_settings` to select
this explicitly. Japan cash-account purchases may also select JPY or USD via
`JapanTradeCurrency`; the caller must know the account's eligibility.
The client does not infer tax classification or currency.

## Account and US instrument reads

All 12 regional references describe the same four read operations:
`GET /trading/instruments/stocks/profiles/list`, `GET /trading/accounts/list`,
`GET /trading/assets/balances/get`, and `GET /trading/assets/positions/list`.
The instrument query always selects US_STOCK, even in HK and JP where the
reference includes other markets. US directory ETF leverage metadata is
retained as reported. Account listing preserves documented regional account
labels, classes and type spellings, including accounts outside the equity
trading scope. Account positions preserve reported instrument types and
read-only leg evidence; this does not enable orders for those products.

The [AU position reference][au-position] lists `cost_price`. AU Test also
returned `cost_price_with_fees` and `total_cost` on US equity positions.
`AccountPosition` preserves each additional value independently as an exact
`Decimal` when supplied and leaves missing values as `None`. The client does
not derive one cost from another or infer fees, lot matching or realized
profit and loss from these figures.

US [balance][us-balance] permits absence of buying power and requires aggregate
net liquidation and day profit/loss evidence. HK [balance][hk-balance] requires
net liquidation in production and, with MY [balance][my-balance], settled/unsettled cash,
withdrawable balance and unpaid interest. The client accepts exact scientific
decimal strings for the withdrawable balance. AU requires a position ID and
account buying power. All regions retain original currency codes. The account
discovery schemas describe each deployment's account classifications and
optional labels under the regional account-list reference.

The JP [positions][jp-position] response includes original and base currency
market values and the exchange rate. Equity rows require instrument identity,
exchange and available quantity. They may omit the position ID. JP Test also
returns bond rows identified by position ID. A bond may report the instrument,
exchange, available quantity and tax classification on its nested `items`.
The client keeps those items under the parent position and leaves absent parent
fields unset. It accepts exact scientific text such as `"0E-10"` for available
quantity and the item exercise price.

`AccountPosition.symbol` uses the response-only `PositionSymbol` type.
`as_str()` preserves internal spaces on bond symbols. Stock requests still
require a validated `StockSymbol`. Reading a bond holding confers no trading
capability.

On 2026-12-28 UTC, shared test accounts in [AU][au-accounts] and SG reported
`MRGN` with `INDIVIDUAL_MRGN`. HK reported `MRGN` with `INSTITUTIONAL_MRGN`.
The client preserves `MRGN` as `AccountType::Mrgn`, distinct from `MARGIN`.
These fields alone establish neither trading permissions nor account mode.

The same test run found two omissions. HK returned aggregate and per-currency
cash without `total_net_liquidation_value`. BR returned separate day, overnight
and night-trading amounts without `buying_power`. The client accepts these
omissions only on the respective test deployments and returns `None` for the
missing value. It preserves the reported amounts, including explicit zeros.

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
  `TimeInForce` preserves `DAY` and `GTC` for submissions. Both fractional and short orders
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
  Omitted bounds retain the provider default (last seven days). Regional
  look-back limits are enforced by the venue; AU documents a six-month maximum
  and the [US history][us-history] reference documents availability from
  2018-05-21. Open orders also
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

Use `place_order_if` or `replace_order_if` when permission can change during
rate admission or connection setup. After both waits, the client calls the
guard once if the request reaches the final check. The guard must return
promptly. Returning `false` yields `Error::OrderGuardRefused` with an `Unsent`
disposition, releases the reserved capacity and sends no request. Returning
`true` permits a single attempt. The client rechecks authorization and
deadlines and commits admission without another await before dispatch.
A refusal at any of those checks still leaves the request unsent.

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
responses preserve source row order and the optional pagination cursor. A
`NORMAL` envelope must contain exactly one order. Any supplied envelope
client order ID must agree with the nested identity; the US reference permits
absence of the envelope ID, where the nested identity remains required.
Any missing or conflicting required field yields a typed decode failure.
The [AU December changelog][changelog]
removed `total_quantity` as a requirement for the two listing routes, so it
remains optional there; the [US history][us-history] and [open][us-open]
references require both `total_quantity` and `entrust_type` in each listing row.
Order detail still requires both fields across the regions.
US/HK/JP references require `place_time_at`; AU removed that spelling in its
2026-08-29 changelog and requires `place_time`. The client retains each
supplied timestamp field independently, rejects contradictory values and
validates the required spelling for the selected dialect. As documented for
[US history][us-history] and [JP history](https://developer.webull.co.jp/apis/docs/reference/order-history.md),
the base fields can also carry Unix milliseconds as 13 decimal digits in a
string. The corresponding `*_at` fields require ISO timestamps.
The detail response also retains optional commission and fee breakdowns.
Order prices, share quantities, amounts, fees and commissions are exact decimal
strings; numeric JSON values and unrepresentable values are refused. A future
status is retained as explicit unknown evidence rather than interpreted as a
fill or rejection. The documented `CANCELED` and `CANCELLED` spellings are
distinct known evidence. History and open-order pages have an ordered
`OrderPageEntry` variant. A normal US equity order is strictly decoded into
`Equity`; positively identified unsupported order combinations, instrument
types, markets, categories or order styles produce `OutsideScope` with the
reported group and nested identity and discriminator evidence. This permits
mixed account pages to retain supported orders and cursors without creating
trading APIs for other products. Unknown or malformed supported fields still
produce typed decode errors; order detail remains strict. TH history reported
a `SLAVE` child group, preserved as `ListedComboType::Child` outside the normal
equity order path.

## Hong Kong execution history

`Client::order_executions` signs a v3 [HK execution query][hk-executions] for
one explicit account. Other deployments refuse the read before rate admission.
Use `OrderExecutionsRequest::builder(account_id)` to select the filters.

| Filters | Records requested |
| --- | --- |
| Account only | From the start of the UTC date seven days ago through the end of today in UTC |
| `client_order_id` only | All available reports for that order |
| `date_range(start, end)` | Both UTC dates inclusive, sent as `start_date` and `end_date` in `YYYY-MM-DD` form |
| Both | Reports for that order within the inclusive dates |

Each call returns one page in source order. Pass its opaque `pagination_key`
unchanged to the next request with the same account and filters. The endpoint
lists no `last_execution_id` request parameter. Each row retains its own
`execution_id`, `order_id` and `client_order_id`. The client rejects a page
if a required field is missing, a row contradicts an explicit filter, or a
timestamp does not match the UTC millisecond format.

| Evidence | Interpretation |
| --- | --- |
| `status` | Order state at the reported time |
| `execution_type` | Action including `FILL`, `PARTIAL_FILL`, `CANCELED` or `EXPIRED` |
| `filled_quantity`, `filled_price` | Quantity and average price for this execution |
| `total_filled_qty`, `leaves_qty` | Cumulative quantity filled and quantity remaining |
| `total_quantity`, `limit_price` | Order size and limit price when supplied |

All financial fields are optional exact decimal strings. An empty limit price
is absent. Unknown status, execution type and order type codes remain separate
provider evidence. Historical order types grant no submission capability.

> [!IMPORTANT]
> Execution reports include actions without a trade. The response supplies
> neither fees nor currency, and pagination alone cannot establish complete
> trade-event replay.

## Verification

`tests/order_executions.rs` uses synthetic HK pages to check signatures,
filters, cursors, query admission, expiration and malformed records.
`tests/trading_orders.rs` contains synthetic loopback cases for the seven
shared order routes across all 12 regional deployments, and `tests/trading_account.rs`
pins the shared instrument/account routes and regional evidence. These exercise all four order kinds, fractional quantity and
cash amount bodies, session and identity evidence, price and amount constraints,
reservation admission, unknown and definitive failure codes, partial and
mismatched acknowledgments, cursor pagination, and invalid response records.
Raw loopback sockets reproduce delayed, disconnected and truncated mutation
responses.

## Demo verification

On 2026-12-28 UTC the regional [SDK test accounts](https://developer.webull.com.au/apis/docs/sdk/)
returned account lists and the AAPL directory entry in all 11 deployments
below. A preview check used one share, DAY, CORE, both market and limit.
Subscriptions were checked independently. Each result describes that account
and test host at the time of the check. The separate US sandbox was untested.

| Region | Preview | gRPC | SSE | Other observations |
| --- | --- | --- | --- | --- |
| AU | Accepted | Accepted | 404 | ALL limit accepted, fills and cancellation observed |
| HK | Accepted | Accepted | Accepted | ALL limit accepted with default signature protocol |
| JP | Accepted | Accepted | 404 | Explicit GENERAL, ALL limit accepted, mixed equity and bond holdings |
| SG | 403 | Accepted | 404 | Balance, holdings and order reads also refused |
| TH | Accepted | Accepted | 404 | ALL limit accepted, mixed order history |
| MY | Accepted | 503 | 503 | Snapshot permission denied |
| UK | Accepted | Accepted | 404 | Balance, holdings and order reads succeeded |
| BR | Accepted | Status 7 | 403 | Balance omitted buying power |
| MX | Accepted | HTTP 464 | 403 | Order reads included Unix milliseconds |
| ZA | Accepted | Accepted | 404 | ALL limit accepted |
| EU | 417 | Accepted | 404 | Balance returned 417, a repeat positions read returned 429 |

An offline replay of six anonymized JP Test position responses from
2026-12-29 UTC decoded 72 equities and five bonds. Each bond had one item.
The responses included scientific decimal text for an equity's available
quantity and for two bond items' exercise prices.

All nine accounts that accepted the initial previews also accepted CORE DAY
stop and stop-limit previews, and a CORE GTC limit. AU, HK, JP, TH and ZA
also accepted DAY limit previews for ALL, NIGHT and ALL_DAY. These checks
measured estimates only.

Only the AU test account received orders. All three limit orders were
cancelled with zero fills. A price-only edit returned HTTP 417. An edit
including total quantity succeeded, with the old price still visible while
pending and the revised price confirmed in the cancelled detail. Six one-share
market fills returned the test position to zero. The gRPC observations and
REST order details do not establish individual execution identities or replay
coverage. Remaining checks are tracked in [issue #3](https://github.com/SharurTrading/webull-rs/issues/3)
and [issue #6](https://github.com/SharurTrading/webull-rs/issues/6).

A separate read-only HK sandbox check decoded six execution pages across three
demo accounts, including one empty page. The 344 reports included 149 fills
or partial fills. None reported `EXPIRED`, which has synthetic coverage only.

[overview]: https://developer.webull.com.au/apis/docs/trade-api/overview.md
[au-accounts]: https://developer.webull.com.au/apis/docs/reference/account-list/
[stock]: https://developer.webull.com.au/apis/docs/trade-api/stock.md
[preview]: https://developer.webull.com.au/apis/docs/reference/common-order-preview.md
[place]: https://developer.webull.com.au/apis/docs/reference/common-order-place.md
[replace]: https://developer.webull.com.au/apis/docs/reference/common-order-replace.md
[cancel]: https://developer.webull.com.au/apis/docs/reference/common-order-cancel.md
[history]: https://developer.webull.com.au/apis/docs/reference/order-history.md
[open]: https://developer.webull.com.au/apis/docs/reference/order-open.md
[detail]: https://developer.webull.com.au/apis/docs/reference/order-detail.md
[hk-executions]: https://developer.webull.hk/apis/docs/reference/order-execution.md
[changelog]: https://developer.webull.com.au/apis/docs/changelog.md
[sdk-place]: https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/trade/request/v3/place_order_request.py#L34-L56
[au-overview]: https://developer.webull.com.au/apis/docs/trade-api/overview.md
[us-overview]: https://developer.webull.com/apis/docs/trade-api/overview.md
[hk-overview]: https://developer.webull.hk/apis/docs/trade-api/overview.md
[jp-overview]: https://developer.webull.co.jp/apis/docs/trade-api/overview.md
[sg-overview]: https://developer.webull.com.sg/apis/docs/trade-api/overview.md
[th-overview]: https://developer.webull.co.th/apis/docs/trade-api/overview.md
[my-overview]: https://developer.webull.com.my/apis/docs/trade-api/overview.md
[uk-overview]: https://developer.webull-uk.com/apis/docs/trade-api/overview.md
[br-overview]: https://developer.webull.com.br/apis/docs/trade-api/overview.md
[mx-overview]: https://developer.webull.com.mx/apis/docs/trade-api/overview.md
[za-overview]: https://developer.webull.co.za/apis/docs/trade-api/overview.md
[eu-overview]: https://developer.webull.eu/apis/docs/trade-api/overview.md
[jp-stock]: https://developer.webull.co.jp/apis/docs/trade-api/stock.md
[jp-place]: https://developer.webull.co.jp/apis/docs/reference/common-order-place.md
[jp-preview]: https://developer.webull.co.jp/apis/docs/reference/common-order-preview.md
[us-balance]: https://developer.webull.com/apis/docs/reference/account-balance.md
[hk-balance]: https://developer.webull.hk/apis/docs/reference/query-account-balance.md
[my-balance]: https://developer.webull.com.my/apis/docs/reference/account-balance.md
[au-position]: https://developer.webull.com.au/apis/docs/reference/account-position.md
[jp-position]: https://developer.webull.co.jp/apis/docs/reference/account-position.md
[us-history]: https://developer.webull.com/apis/docs/reference/order-history.md
[us-open]: https://developer.webull.com/apis/docs/reference/order-open.md
