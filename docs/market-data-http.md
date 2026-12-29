<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Stock market data HTTP contract

> Reference the regional stock market data routes, request filters and response semantics.

The AU-listed US stock and ETF HTTP routes are implemented in
`webull_client::market_data` for all twelve reviewed regional deployments.
The route reference schemas were checked on 2026-12-18. All six access patterns
are exposed as typed `Client` methods, with regional field and request
validation. Market data requests require successful client authentication and
share the configured regional market-data rate window. Access depends on the
customer's OpenAPI permission.

## Route and model coverage

| AU reference | Method and relative path | Client method | Request and response |
| --- | --- | --- | --- |
| [Tick][tick] | `GET /market-data/stocks/ticks/list` | `stock_ticks` | `TickRequest` → `Ticks` |
| [Snapshot][snapshot] | `GET /market-data/stocks/snapshots/list` | `stock_snapshots` | `SnapshotRequest` → `Vec<Snapshot>` |
| [Quotes][quotes] | `GET /market-data/stocks/depths/list` | `stock_quotes` | `QuoteRequest` → `Quotes` |
| [Footprint][footprint] | `GET /market-data/stocks/footprints/list` | `stock_footprints` | `FootprintRequest` → `Vec<Footprints>` |
| Historical Bars, single symbol | `POST /market-data/stocks/bars/list` | `stock_historical_bars` | `StockSymbol` + `HistoricalBarsQuery` → `HistoryBarsBatch` |
| [Historical Bars, batch][history] | `POST /market-data/stocks/bars/list` | `stock_historical_bars_batch` | `HistoricalBarsRequest` → `HistoryBarsBatch` |

The route references default to `x-version: v3`. The [generic Data API
example][data-api] shows an older `v2` snapshot path. The specific current regional
references and the pinned official SDK use the `v3` paths above. Authentication
and signing are performed by the shared client transport. The [AU signature
reference][signature] and current SDK use HMAC-SHA256 by default; explicitly
HK-qualified clients can select the region's documented legacy dialect. See
[SECURITY.md](../SECURITY.md).

The [AU overview][overview] still links to the former single-symbol bar reference, which
returned 404 when reviewed. The [official SDK implementation][sdk-bars] at
commit `ff267fa6e30bda1ca10f89bb3014356d1d33f942` marks the former
`/market-data/stocks/bars/get` endpoint unavailable and delegates single-symbol
queries to the batch route. This client uses the same one-symbol batch
operation, preserving the real response envelope. It does not call a retired
endpoint or synthesize the missing row for a single-symbol request.

## Constraints and filter semantics

- Tick requests use one symbol, a US stock or ETF category, a non-empty
  comma-delimited session selection, and a count of 1–1000 (default 30).
- Snapshot requests accept 1–100 symbols, with explicit extended-hours and
  overnight booleans (both default false).
- Quotes accept one symbol, a depth of 1–50, and an overnight boolean (default
  false). The AU route documents depth 1 for L1 and default 10 for L2; the
  [official SDK quotes method][sdk-quotes] documents a US L2 maximum of 50.
- Footprints accept 1–20 symbols and `US_STOCK` only. The common intervals
  are `S5`, `S15`, `M1`, `M5`, and `M30`. The JP route uses its different
  explicit enum documented below. Count may be omitted (provider default 200), or set to
  1–1200. The explicit `real_time_required` flag defaults to false. The route
  text says the flag applies to unfinished minute bars and states that `OVN`
  is unsupported despite listing it in its generic enum. The client therefore
  rejects overnight footprint selections.
- Batch bars accept 1–20 symbols and `S5`, `S15`, `M1`, `M5`, `M15`, `M30`,
  `M60`, `M120`, `M240`, `D`, `W`, `M`, or `Y`. Optional `count` is an integer
  in the JSON body, with maximum of 1200 (1650 for `M1`). An explicit
  `real_time_required` is transmitted as a JSON boolean. The AU batch reference
  distinguishes the booleans using completed bars up to a whole hour for true,
  and the most recent market data for false. The client preserves this literal
  value; omitting it leaves provider defaults in force. The US reference uses
  Y/N wording in the description (latest data for Y) while preserving the
  boolean JSON schema. No translation of the literal value is attempted. The optional session
  filter accepts all four US sessions. Its wire value is a comma-delimited
  string. The body symbol list is a JSON array as specified by the reference.

The AU batch reference describes maximum available historical ranges (180 days for
minute bars, five years for daily bars). No fixed date range is inferred from a
count. Both the [Python SDK][sdk-bars] and the [Java SDK][java-bars] accept
`start_time` and `end_time` on the shared batch route. US, HK and JP also
describe them in their regional references. For every region, the client
sends each supplied bound as a Unix timestamp in integer milliseconds and
omits absent bounds. An inverted range or sub-millisecond
precision is refused, and paired bounds are limited to 180 days for minute bars
and five calendar years for daily bars. The daily boundary is the UTC anniversary
of the start time, with February 29 clamped to February 28 in the destination
non-leap year. One-sided bounds and other intervals have no inferred range ceiling.

> [!IMPORTANT]
> Delayed-data permissions can shift the requested range. The response can
> include a bar immediately before the requested start. The client preserves
> provider timestamps and all returned bars. Check those timestamps when an
> exact window matters.

US and HK additionally accept `adjust_type` as `NO_ADJ`,
`PRE_ADJ`, or `AFTER_ADJ` for no, forward, or backward adjustment. The client
preserves the explicit filter and omits parameters not supplied by the caller.
Symbols are preserved without case normalization, and duplicate request
symbols or sessions are rejected so the client preserves request attribution.

## Regional contract variants

The built-in region or explicit region on `Endpoints::custom_for_region`
selects the contract. `Endpoints::custom` retains the AU contract. Validation
refuses unsupported regional filters or categories before signing or sending.

| Region | HTTP product categories | Tick session required | Bar sessions required | Quote order array required | Bar time bounds | Bar adjustment |
| --- | --- | --- | --- | --- | --- | --- |
| AU, ZA | Stock, ETF | Yes | Yes | No | Yes | No |
| US | Stock, ETF | Yes | No | Yes | Yes | Yes |
| HK | Stock, ETF | No | No | Yes | Yes | Yes |
| JP | Stock, ETF | No | No | No | Yes | No |
| SG, TH, MY, UK, BR, MX | Stock, ETF | No | No | No | Yes | No |
| EU | Stock | No | No | No | Yes | No |

Footprints always accept the US stock category only. The EU request schemas
list `US_STOCK` only, despite the overview listing ETFs; ETF selections are
refused there. The US historical-bars enum excludes `S5` and `S15`. JP's
footprint enum explicitly lists `M1`, `M5`, `M15`, `M30`, `M60`, `M120`, `M240`,
`D`, `W`, `M`, and `Y`; its description still names the common second-based
intervals. The client follows the machine-readable enum and refuses second
intervals in JP. Other routes use the common sets above. HK and US snapshots
include optional `turnover`, `eps`, `eps_ttm`, `lot_size`, and `bps` financial
strings, decoded with exact precision and no unit conversion.

The product ceiling is the AU-listed stock and ETF family. HK/JP local equity
categories and separately documented option, future, crypto, and event-contract
families remain outside this contract.

## Response semantics

All numeric financial values are decoded from exact JSON string text via
`Decimal::from_str_exact`. JSON numbers and unrepresentable precision are
rejected. The client preserves distinct price, volume, quantity, change amount,
and change ratio fields without converting ratios to percentages. Quote order
and broker attribution lists retain source order and distinguish absent from
empty lists. Footprint price maps use ordered decimal keys and exact decimal
quantities; duplicate numeric prices are refused instead of overwriting
accepted entries. Footprint totals are not recomputed from buy/sell details.

Tick times use string-valued Unix milliseconds; snapshot times use integer-valued
Unix milliseconds. The quote reference shows millisecond strings, while a live AU
production probe on 2026-12-18 returned an integer-valued `quote_time`. The decoder
accepts both exact representations. Bar and footprint examples use offset-bearing
ISO-8601 strings with a compact `+0000` offset, while the Data API and historical
bars description document Unix timestamps. The bar decoder accepts string-valued
milliseconds and offset-bearing ISO timestamps without float conversion.

The same live AU probe returned the singular `trading_session` field for daily
bars with an explicitly empty string. The response model accepts that spelling
alongside the documented plural `trading_sessions`. `HistoricalBarSessions`
distinguishes `Omitted`, `Empty`, and `Reported` selection evidence. AU and ZA
require the field, whereas other regional schemas omit it. The tick session is
optional in the response model and must be present for AU, US and ZA. A present
malformed session is invalid for any region. Local fixtures cover the documented
region variants and the observed AU differences.

Snapshot's schema declares only symbol as required and explicitly describes
unavailable fields when no trading occurred. Its remaining fields therefore
use `Option`, without fabricated zeroes. Valid empty response collections are
retained. Returned rows must name a requested symbol, with one row per symbol;
no output is synthesized for omitted batch rows. Source order is retained for
all provider arrays. Identity evidence, bar/trade/footprint record fields, depth
levels, and batches must decode completely. Missing required or malformed
record evidence returns a typed HTTP decode error retaining status and request
identity. Unknown tick direction text is preserved as an opaque value.

## Verification

`tests/market_data_rest.rs` exercises all six access patterns with synthetic local
fixtures, including signed request headers, exact filters and response models,
optional fields, precision failures, authentication refusal before sending,
unsolicited or duplicate symbol responses, and duplicate footprint price keys.
Regional loopback fixtures exercise the session and quote-order presence rules,
category and interval rejection, optional bar filters and additional snapshot
scalars. Signed loopback requests cover paired and one-sided time bounds in
all twelve regions. Separate Webull Test checks with the official client in
AU, SG, HK and JP returned distinct regular-session bars for November and
December windows, compared with an unbounded latest-bars request.
The fixtures contain no operator credentials and require no market entitlement.
The AU live probe verified tick, snapshot, quotes, and both historical-bar access
patterns. Footprint requires entitlement that was unavailable during the probe;
the remaining live verification is tracked in
[issue #3](https://github.com/SharurTrading/webull-rs/issues/3).

[overview]: https://developer.webull.com.au/apis/docs/market-data-api/overview.md
[data-api]: https://developer.webull.com.au/apis/docs/market-data-api/data-api.md
[signature]: https://developer.webull.com.au/apis/docs/authentication/signature/
[tick]: https://developer.webull.com.au/apis/docs/reference/tick.md
[snapshot]: https://developer.webull.com.au/apis/docs/reference/snapshot.md
[quotes]: https://developer.webull.com.au/apis/docs/reference/quotes.md
[footprint]: https://developer.webull.com.au/apis/docs/reference/footprint.md
[history]: https://developer.webull.com.au/apis/docs/reference/historical-bars.md
[sdk-bars]: https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/data/quotes/market_data.py#L29-L92
[java-bars]: https://github.com/webull-inc/webull-openapi-java-sdk/blob/d4505a2233cd4e2cdd9f2c7f94a5368fbcebc353/webull-openapi-java-sdk/src/main/java/com/webull/openapi/data/DataClient.java#L107-L162
[sdk-quotes]: https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/data/quotes/market_data.py#L113-L130

### Regional references

Each regional root below provides the `reference/tick.md`, `snapshot.md`,
`quotes.md`, `footprint.md`, and `historical-bars.md` schemas, except Thailand,
which uses `reference/trade-api/` for those pages. The common method, path,
version, parameter, response type, and field-presence declarations were checked.

| Region | Reference documentation | Key variant sources |
| --- | --- | --- |
| US | [Market data overview](https://developer.webull.com/apis/docs/market-data-api/overview/) | [Bars](https://developer.webull.com/apis/docs/reference/historical-bars.md), [Snapshot](https://developer.webull.com/apis/docs/reference/snapshot.md), [Quotes](https://developer.webull.com/apis/docs/reference/quotes.md) |
| HK | [Market data overview](https://developer.webull.hk/apis/docs/market-data-api/overview/) | [Bars](https://developer.webull.hk/apis/docs/reference/historical-bars.md), [Snapshot](https://developer.webull.hk/apis/docs/reference/snapshot.md), [Quotes](https://developer.webull.hk/apis/docs/reference/quotes.md) |
| JP | [Market data overview](https://developer.webull.co.jp/apis/docs/market-data-api/overview/) | [Footprint](https://developer.webull.co.jp/apis/docs/reference/footprint.md), [Bars](https://developer.webull.co.jp/apis/docs/reference/historical-bars.md) |
| SG | [Market data overview](https://developer.webull.com.sg/apis/docs/market-data-api/overview/) | [Tick](https://developer.webull.com.sg/apis/docs/reference/tick.md), [Bars](https://developer.webull.com.sg/apis/docs/reference/historical-bars.md) |
| TH | [Market data overview](https://developer.webull.co.th/apis/docs/market-data-api/overview/) | [Tick](https://developer.webull.co.th/apis/docs/reference/trade-api/tick.md), [Bars](https://developer.webull.co.th/apis/docs/reference/trade-api/historical-bars.md) |
| AU | [AU overview][overview] | [Tick][tick], [Bars][history] |
| MY | [Market data overview](https://developer.webull.com.my/apis/docs/market-data-api/overview/) | [Tick](https://developer.webull.com.my/apis/docs/reference/tick.md), [Bars](https://developer.webull.com.my/apis/docs/reference/historical-bars.md) |
| UK | [Market data overview](https://developer.webull-uk.com/apis/docs/market-data-api/overview/) | [Tick](https://developer.webull-uk.com/apis/docs/reference/tick.md), [Bars](https://developer.webull-uk.com/apis/docs/reference/historical-bars.md) |
| BR | [Market data overview](https://developer.webull.com.br/apis/docs/market-data-api/overview/) | [Tick](https://developer.webull.com.br/apis/docs/reference/tick.md), [Bars](https://developer.webull.com.br/apis/docs/reference/historical-bars.md) |
| MX | [Market data overview](https://developer.webull.com.mx/apis/docs/market-data-api/overview/) | [Tick](https://developer.webull.com.mx/apis/docs/reference/tick.md), [Bars](https://developer.webull.com.mx/apis/docs/reference/historical-bars.md) |
| ZA | [Market data overview](https://developer.webull.co.za/apis/docs/market-data-api/overview/) | [Tick](https://developer.webull.co.za/apis/docs/reference/tick.md), [Bars](https://developer.webull.co.za/apis/docs/reference/historical-bars.md) |
| EU | [Market data overview](https://developer.webull.eu/apis/docs/market-data-api/overview/) | [Tick](https://developer.webull.eu/apis/docs/reference/tick.md), [Snapshot](https://developer.webull.eu/apis/docs/reference/snapshot.md), [Quotes](https://developer.webull.eu/apis/docs/reference/quotes.md), [Bars](https://developer.webull.eu/apis/docs/reference/historical-bars.md) |
