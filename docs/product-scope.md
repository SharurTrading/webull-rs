<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Product scope: all Webull regions, AU-listed product families

> Identify the supported product ceiling, regional deployment contracts and verification status.

The client targets all twelve documented Webull regions. The **Webull Australia
(AU)** catalogue defines the product-scope ceiling: the products, markets,
order types, endpoint groups, permissions, and event channels this client may
bind to where the selected region documents them. See
[Current implementation status](#current-implementation-status).

The AU product pages were checked on 2026-12-27. Their content, and the AU
changelog, remain the provider evidence; this document records the reviewed
scope as of that date.

## Scope and infrastructure

- **Deployment coverage:** US, HK, JP, SG, TH, AU, MY, UK, BR, MX, ZA and EU.
- **Product bindings follow the regional intersection.** A capability must
  belong to the AU-reviewed product scope and be documented for the selected
  region. Do not infer AU support from other regional documentation, generic
  SDK capability, or unrelated changelog entries. Regional differences in the
  native request and response contracts of supported products are in scope.
- **Regional semantics:** `Region`, `Environment`, `Endpoints`, and
  `RateLimitConfig::for_region` select the deployment, rates and native API
  dialect. Secure market-stream and trade-event service hosts follow the same
  region and environment. Known unavailable capabilities are refused before
  sending, and account-specific permissions remain provider-controlled.
- **Product scope does not claim implementation.** A declaration here means the
  operator intends to cover the AU-listed surface in each region where
  available. See [Current implementation
  status](#current-implementation-status) and `WB-FOLLOWUP-01`.
- **Rate budgets are not authorization.** The rate tables in
  [docs/rate-limits.md](rate-limits.md) are admission budgets, not product
  authorization or implementation evidence.

## Regional service endpoints

The regional SDK environment tables identify the distinct REST, market-data
broker and trade-event hosts. The secure market-data transport uses WebSocket
port 8883 and `/mqtt`; the trade-event service uses TLS HTTP/2. These host
selections are tested for both environments in all twelve regions. The regional
SDK and API reference links are listed in the [rate-limit guide](rate-limits.md#sources).

| Region | Market stream production | Market stream test | Trade events production | Trade events test |
| --- | --- | --- | --- | --- |
| US | `data-api.webull.com` | `data-api.sandbox.webull.com` | `events-api.webull.com` | `events-api.sandbox.webull.com` |
| HK | `data-api.webull.hk` | `data-api.sandbox.webull.hk` | `events-api.webull.hk` | `events-api.sandbox.webull.hk` |
| JP | `data-api.webull.co.jp` | `data-api.uat.webullbroker.com` | `events-api.webull.co.jp` | `jp-openapi-events.uat.webullbroker.com` |
| SG | `data-api.webull.com.sg` | `data-api.uat.webullbroker.com` | `events-api.webull.com.sg` | `sg-events-api.uat.webullbroker.com` |
| TH | `data-api.webull.co.th` | `data-api.uat.webullbroker.com` | `events-api.webull.co.th` | `th-events-api.uat.webullbroker.com` |
| AU / ZA | `data-api.webull.com.au` | `data-api.uat.webullbroker.com` | `events-api.webull.com.au` | `au-events-api.uat.webullbroker.com` |
| MY | `data-api.webull.com.my` | `data-api.uat.webullbroker.com` | `events-api.webull.com.my` | `my-events-api.uat.webullbroker.com` |
| UK | `data-api.webull-uk.com` | `data-api.uat.webullbroker.com` | `events-api.webull-uk.com` | `uk-events-api.uat.webullbroker.com` |
| BR | `data-api.webull.com` | `us-data-api.uat.webullbroker.com` | `events-api.webull.com` | `events-api.sandbox.webull.com` |
| MX | `data-api.webull.com` | `us-data-api.uat.webullbroker.com` | `events-api.webull.com` | `us-openapi-quotes-api.uat.webullbroker.com` |
| EU | `data-api.webull.com` | `us-data-api.uat.webullbroker.com` | `events-api.webull.eu` | `eu-events-api.uat.webullbroker.com` |

The US [market-data FAQ](https://developer.webull.com/apis/docs/market-data-api/faq/)
explicitly lists the secure sandbox WebSocket URL. The BR
[trade-event reference](https://developer.webull.com.br/apis/docs/reference/custom/subscribe-trade-events.md)
lists `events-api.sandbox.webull.com` while its SDK table lists a legacy UAT
host. The event-specific reference governs the built-in BR test selection.
The MX event reference lists production only; its
[SDK environment table](https://developer.webull.com.mx/apis/docs/sdk.md)
explicitly documents the UAT trade-event host shown above. The BR and MX
test hosts refused subscriptions during the [demo checks](trading-orders.md#demo-verification).
Regional verification is tracked in [issue #6](https://github.com/SharurTrading/webull-rs/issues/6).
Explicit endpoint constructors permit trusted deployment
overrides without changing the selected regional dialect.

## Current implementation status

The regional product contracts are verified with synthetic loopback fixtures.
The [demo checks](trading-orders.md#demo-verification) cover 11 regional
account directories and an AU paper order lifecycle. Remaining AU verification
is tracked in
[issue #3](https://github.com/SharurTrading/webull-rs/issues/3).

| Area | Current status |
| --- | --- |
| Credentials, regional signature dialects, and request transport | Implemented |
| Token lifecycle and `GET /openapi/config` | Implemented |
| Endpoint selection (`Region`/`Environment`) and regional rate defaults | Implemented across all twelve documented regions and both environments, with explicit custom deployment overrides |
| Rate admission, exit reserve, and rate config | Implemented |
| Stock instruments, account list, balance, and positions | Typed bindings and regional contract tests |
| Preview, place, replace, cancel, order history, open orders, order detail | All-region contract tests, previews in nine test deployments and AU paper orders |
| [Order execution history](trading-orders.md#hong-kong-execution-history) | HK-only read, synthetic contract tests and HK sandbox pages |
| Trade events gRPC and SSE | Regional HTTP/2 tests, eight gRPC test subscriptions, HK SSE subscription and AU gRPC order events |
| Tick, snapshot, depth quotes, historical bars single and batch | Typed bindings, regional contract tests and successful AU live reads |
| Footprint | Typed binding and regional contract tests; AU probe reported missing entitlement |
| MQTT subscribe/unsubscribe and streaming event models | Secure WebSocket transport, regional endpoint and protocol tests, AU live quote/snapshot/tick delivery and successful cleanup |

Product scope declarations in this document do not extend implementation or
permission evidence. See the route-specific contract documents for semantics and
verification. On 2026-12-18 the read-only AU probe observed all three
subscribed streaming event types. The Footprint permission was unavailable.

On 2026-12-28 UTC, the [regional demo checks](trading-orders.md#demo-verification)
returned snapshots, ticks, quotes, single and batch historical bars on every
tested deployment except MY, which returned HTTP 403. All 11 returned HTTP 403
for Footprint with `MARKET_DATA_NOT_SUBSCRIBED`. No permission was purchased.

| Market stream test hosts | Observed result |
| --- | --- |
| AU, SG, UK, BR, MX, ZA | Subscribe returned HTTP 403 with uncertain remote state |
| MY | Subscribe returned HTTP 503 with uncertain remote state |
| HK, JP, TH | WebSocket handshake failed, transport lost and MQTT code 104 respectively |
| EU | Subscribed and cleaned up, no data within nine seconds |

## Trading API (AU)

### Markets and order types

The AU Stock Trading page says the Stock Orders API supports placing, modifying,
and cancelling orders for **stocks and ETFs on the US market**. The AU Trading
API Overview lists US Equities and its feature matrix marks these order types
for US stocks:

| Order type | AU scope |
| --- | --- |
| Market Order | In scope |
| Limit Order | In scope |
| Stop Loss | In scope |
| Stop Loss Limit | In scope |

No other order type or market is listed as supported by the AU trade pages.

### Available endpoint groups

The current AU Trading API Overview lists these groups and endpoints:

| Group | Endpoints in scope |
| --- | --- |
| Instruments | Stock Instruments |
| Account | Account List, Account Balance, Account Positions |
| Orders | Preview Order, Place Order, Replace Order, Cancel Order, Order History, Open Orders, Order Detail |
| Real-Time Events | Trade Event Subscription |

Trade Event Subscription is listed as **gRPC** in the current AU Trading API
Overview. The [AU changelog](https://developer.webull.com.au/apis/docs/changelog/)
entry for **2026-11-28** adds an **SSE** channel (`POST /subscribe/sse`,
HTTP/2, `text/event-stream` with JSON frames) alongside gRPC and notes that one
App Key can hold only one active subscription across both channels. The trade
event subscription feature family is in scope; its channels and constraints
must be implemented and tested as documented before being claimed.

### Trading API boundary

The trading scope does not include any account, instrument, order, or event
endpoint group not listed above. In particular, batch order entry, options or
multi-leg order workflows, and any other market's instruments remain outside the
AU product scope.

## Market data API (AU)

### Markets and permissions

The current AU Market Data API Overview lists these supported markets and
products:

| Market | Product or permission | How it is accessed |
| --- | --- | --- |
| US Market | Stocks and ETFs | Subscribe Nasdaq Basic (Level 1, free) or Nasdaq Totalview (Level 2) for Non-Display OpenAPI usage |
| US Market | Overnight Session | Subscribe Overnight Consolidated Level 2 for real-time 50-level depth |
| US Market | Order Flow | Subscribe Order Flow Non-display for Footprint and Time Price Opportunity indicators |

The AU overview cautions that market-data subscriptions purchased through the
Webull mobile or desktop app are independent of OpenAPI, that a separate
OpenAPI subscription is required, and that only one device may access LV1/LV2
data at a time. Each deployment enforces its own market-data permissions.

### Available endpoints

The AU Market Data API Overview lists these stock-data endpoints and streaming
operations:

| Access pattern | Endpoints in scope |
| --- | --- |
| Data API (HTTP) | Tick, Snapshot, Quotes, Footprint, Historical Bars (Single Symbol), Historical Bars (Batch) |
| Real-Time Streaming | Subscribe, Unsubscribe (MQTT) |

The Data API is HTTP-based. Real-time streaming uses MQTT 3.1.1 over the
documented secure WebSocket channel. Remote cleartext transports remain outside
the security contract.
Other market-data modules or permissions are not listed by the current AU
Market Data API Overview and are outside this product scope unless reviewed and
added here.

The AU changelog entries dated 2026-06-27 and 2026-09-12 and their linked
AU-hosted API references describe 37 watchlist, screener, and fundamentals
endpoints. The AU Market Data Overview omits those groups, and the Data API
guide identifies the overview as the full endpoint list. This conflicting
availability evidence is tracked in
[issue #5](https://github.com/SharurTrading/webull-rs/issues/5). Review actual AU
product availability and permissions before extending the bindings or claims.

## Out of scope

The following remain out of scope until official AU product pages and/or the AU
changelog list them and this document is updated in a reviewed change:

- **Options, futures, crypto, and event contracts.** The AU Trading API feature
  matrix lists only US stocks and the four order types above, and the AU stock
  page is limited to stocks and ETFs on the US market. The AU changelog entry
  for **2026-12-05** removed the options request examples from Place Order and
  Preview Order, and removed the `US_OPTION` note from Tick, Snapshot, and
  Quotes; the supported category values are `US_STOCK` and `US_ETF`.
- **A-share, Hong Kong, and other markets.** The AU trade and market-data
  overviews describe US-market products only.
- **Unlisted order types and features.** Anything not listed in the AU feature
  matrix, endpoint groups, or changelog-derived additions above, including
  batch orders, combo or algo orders, and non-listed market-data modules.

Out-of-scope products must not be exposed through generic endpoint escape
hatches, fixtures, or documentation claims. Regional response evidence about
other products is preserved when the shared account APIs report it, subject to
the appropriate capability restriction for creating requests.
Future product families are tracked in
[issue #4](https://github.com/SharurTrading/webull-rs/issues/4) and will be
reviewed as Webull AU documents their availability.

## Changelog review

The AU changelog is monitored because it governs product-scope additions.
Each supported product's regional API references and changelogs also govern
its regional wire contract. The AU monitor's source is the fixed, unauthenticated
[AU changelog.md](https://developer.webull.com.au/apis/docs/changelog.md) (human
page: [AU changelog](https://developer.webull.com.au/apis/docs/changelog/)).
The latest entry reviewed on **2026-12-27** was **2026-12-26**.
The review record is `.github/au-changelog-review.json`.

| AU change | Contract decision |
| --- | --- |
| Equity-only place, replace and cancel descriptions and removal of the A-share note | Keep the US stock and ETF scope. The trading overview still lists the same operations and limits. |
| Tick, snapshot and depth category wording | The stock and ETF categories remain in scope. Removing a note about options grants no options coverage. |
| Order status and sizing | AU history, open orders and detail use `CANCELED`. Detail distinguishes `QTY` and `AMOUNT`. Retain both cancellation spellings for regional and event responses. |
| Six fundamentals, three news and two screener routes | The [market data overview](https://developer.webull.com.au/apis/docs/market-data-api/overview/) omits these groups. Apply the same availability review as [issue #5](https://github.com/SharurTrading/webull-rs/issues/5). No new bindings or rate budgets are claimed. |

The CI job `au-changelog` runs
[`scripts/ci/check_au_changelog.py`](../scripts/ci/check_au_changelog.py) on
pull requests, pushes to `main`, the weekly schedule (Mondays 06:17 UTC), and
manual dispatch. It compares the latest date heading in the AU changelog with
`.github/au-changelog-review.json`:

- Exit `0`: the reviewed date covers the latest changelog date; no action.
- Exit `1`: a newer AU changelog date was found; review is required.
- Exit `2`: the page or review configuration could not be fetched, parsed, or
  validated; the check cannot prove freshness. A non-zero exit fails the
  `au-changelog` job.

The check uses the fixed source URL, no credentials, no ambient proxies, a
30-second timeout, and rejects non-200 responses and redirects. It reports both
the latest changelog date and the reviewed date, with page/source links, and
appends the result to the job summary.

**Date-only caveat:** the changelog headings are date-only. A newest-heading
comparison detects a newer date, but it cannot detect edits made inside an
already-reviewed date, same-day changes made after review, or a change that
does not introduce a new date heading. The weekly run is periodic, not
continuous. Review the changelog page and its current diff when performing a
review; do not treat a green check as proof that an older entry is unchanged.

### Review procedure

When the check reports a newer date or cannot verify freshness:

1. Read every new AU changelog entry and compare it with this document, the
   [rate-limit guide](rate-limits.md), wire semantics, existing fixtures and
   tests, and the current implementation.
2. Decide explicitly whether each change is in scope, out of scope, or changes
   existing scope, rates, or behavior.
3. In one reviewed change, update `docs/product-scope.md`, the relevant
   fixtures/tests/implementation, and any affected rate or semantic docs, then
   advance `last_reviewed` in `.github/au-changelog-review.json` only after the
   review. An out-of-scope finding still requires a recorded review decision and
   a review-date update; an in-scope finding must not be declared implemented
   until its changes land.
4. Do not disable, bypass, or weaken the `au-changelog` job or advance the
   review date without that review. New product scope follows `WB-SCOPE-01`.
   Deferred implementation follows `WB-FOLLOWUP-01`.

The monitor's offline tests live in `tests/ci/test_au_changelog.py`; they run
without credentials or network access through
`python3 -m unittest discover -s tests/ci -p 'test_*.py'`.

## Sources

- [AU Trading API Overview](https://developer.webull.com.au/apis/docs/trade-api/overview)
  — supported products, feature matrix, endpoint groups, and real-time events.
- [AU Stock Trading](https://developer.webull.com.au/apis/docs/trade-api/stock)
  — stocks and ETFs on the US market; supported order types.
- [AU Market Data API Overview](https://developer.webull.com.au/apis/docs/market-data-api/overview)
  — supported markets, permissions, endpoints, protocols, and access cautions.
- [AU changelog](https://developer.webull.com.au/apis/docs/changelog/) and
  [AU changelog.md](https://developer.webull.com.au/apis/docs/changelog.md) —
  dated changes, including the 2026-11-28 SSE channel and the 2026-12-05
  options-example/`US_OPTION` removals.
- [Rate limits and regional defaults](rate-limits.md) — rate budgets and the US
  fallback policy; not product authorization.

Official provider pages are external and untrusted content. Re-check the
current AU pages before changing scope, implementation, or trading
configuration.
