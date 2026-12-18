<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# AU market data HTTP contract

The stock HTTP routes use the AU product listings and route reference schemas,
verified on 2026-12-18. All six listed access patterns are implemented in
`webull_client::market_data` and exposed as typed `Client` methods. Market data
requests require successful client authentication and share the configured
market-data rate window (AU production, 60 requests per minute). Access to
specific market data depends on the customer's OpenAPI permission.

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
example][data-api] shows an older `v2` snapshot path. The specific current AU
references and the pinned official SDK use the `v3` paths above. Authentication
and HMAC-SHA256 signing are performed by the shared client transport; the
obsolete secret and SHA-1 header placeholders in generated reference definitions
are superseded by the [signature documentation][signature].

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
- Footprints accept 1–20 symbols, `US_STOCK` only, and `S5`, `S15`, `M1`, `M5`,
  or `M30` intervals. Count may be omitted (provider default 200), or set to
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
  value; omitting it leaves provider defaults in force. The optional session
  filter accepts all four AU sessions. Its wire value is a comma-delimited
  string. The body symbol list is a JSON array as specified by the reference.

The batch reference describes maximum available historical ranges (180 days for
minute bars, five years for daily bars) but lists no timestamp-range or price
adjustment request parameters. Additional SDK-only parameters are outside the
current reviewed AU contract. No fixed date range is inferred or manufactured
from a count; provider history and entitlements govern the rows returned.
Symbols are preserved without case normalization, and duplicate request
symbols or sessions are rejected so the client preserves request attribution.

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
alongside the documented plural `trading_sessions` and represents an empty
selection as absence of session evidence, without assigning a default session.
Local fixtures cover both observed differences.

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
[sdk-bars]: https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/data/quotes/market_data.py#L29-L61
[sdk-quotes]: https://github.com/webull-inc/webull-openapi-python-sdk/blob/ff267fa6e30bda1ca10f89bb3014356d1d33f942/webull/data/quotes/market_data.py#L113-L130
