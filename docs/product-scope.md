<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Product scope: Webull Australia (AU)

The operator's region is **Webull Australia (AU)**, and this document is the
AU product coverage statement. It defines the products, markets, order types,
endpoint groups, permissions, and event channels that this client may bind to or
claim. It is a scope statement, not a delivery claim: see
[Current implementation status](#current-implementation-status).

The AU product pages were checked on 2026-12-18. Their content, and the AU
changelog, remain the provider evidence; this document records the reviewed
scope as of that date.

## Scope and infrastructure

- **Operator region:** Webull Australia (AU).
- **Product bindings and claims are AU-only.** Do not infer AU support from US,
  global, or other regional documentation, SDK capability, or a generic
  changelog entry. A feature needs an AU product-page listing and a reviewed
  entry in this document before it is in scope.
- **Endpoint and rate-limit infrastructure stays region-generic.** `Region`,
  `Environment`, `Endpoints`, and `RateLimitConfig::for_region` continue to
  describe the provider's regional deployments and budgets. This scope rule
  restricts product bindings and claims, not that plumbing; the client is not
  AU-locked at the endpoint/rate layer. Choosing a non-AU `Region` does not
  bring that region's products or features into this product scope.
- **Product scope does not claim implementation.** A declaration here means the
  operator intends to cover that AU surface; it does not mean the corresponding
  route, fixture, or test exists. See [Current implementation
  status](#current-implementation-status) and WB-FOLLOWUP-01.
- **Rate budgets are not authorization.** The rate tables in
  [docs/rate-limits.md](rate-limits.md) are admission budgets, not product
  authorization or implementation evidence.

## Current implementation status

The repository implements the listed AU product routes and shared client
foundation. Verification is performed against synthetic loopback fixtures and
read-only AU market data probes. Live execution verification is deferred to the
operator's demo account. Remaining live verification is tracked in
[issue #3](https://github.com/SharurTrading/webull-rs/issues/3).

| Area | Current status |
| --- | --- |
| Credentials, HMAC-SHA256 signing, and request transport | Implemented |
| Token lifecycle and `GET /openapi/config` | Implemented |
| Endpoint selection (`Region`/`Environment`) and regional rate defaults | Implemented; infrastructure is region-generic |
| Rate admission, exit reserve, and rate config | Implemented |
| AU stock instruments, account list, balance, and positions | Typed bindings and local contract tests |
| Preview, place, replace, cancel, order history, open orders, order detail | Typed bindings and local synthetic execution contracts; live execution deferred |
| Trade events gRPC and SSE | Typed server-stream bindings and local HTTP/2 tests; live execution deferred |
| Tick, snapshot, depth quotes, historical bars single and batch | Typed bindings, local contract tests and successful AU live reads |
| Footprint | Typed binding and local contract tests; AU probe reported missing entitlement |
| MQTT subscribe/unsubscribe and streaming event models | Secure WebSocket transport, local protocol tests, live quote/snapshot/tick delivery and successful cleanup |

Product scope declarations in this document do not extend implementation or
permission evidence. See the route-specific contract documents for semantics and
verification. On 2026-12-18 the read-only AU probe observed all three
subscribed streaming event types. The Footprint permission was unavailable.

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

## Market Data API (AU)

### Markets and permissions

The current AU Market Data API Overview lists these supported markets and
products:

| Market | Product or permission | How it is accessed |
| --- | --- | --- |
| US Market | Stocks and ETFs | Subscribe Nasdaq Basic (Level 1, free) or Nasdaq Totalview (Level 2) for Non-Display OpenAPI usage |
| US Market | Overnight Session | Subscribe Overnight Consolidated Level 2 for real-time 50-level depth |
| US Market | Order Flow | Subscribe Order Flow Non-display for Footprint and Time Price Opportunity indicators |

The overview cautions that market-data subscriptions purchased through the
Webull mobile or desktop app are independent of OpenAPI, that a separate
OpenAPI subscription is required, and that only one device may access LV1/LV2
data at a time. The client's market-data scope depends on those AU permissions;
a transport or fixture does not grant them.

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
hatches, fixtures, or documentation claims. The region-generic endpoint and
rate infrastructure does not make an unlisted product part of AU scope.
Future product families are tracked in
[issue #4](https://github.com/SharurTrading/webull-rs/issues/4) and will be
reviewed as Webull AU documents their availability.

## Changelog review

The AU changelog is monitored because the reviewed product scope must follow
provider changes. The source is the fixed, unauthenticated
[AU changelog.md](https://developer.webull.com.au/apis/docs/changelog.md) (human
page: [AU changelog](https://developer.webull.com.au/apis/docs/changelog/)).
The latest dated entry checked for this review was **2026-12-05**; the review
record is `.github/au-changelog-review.json` with `last_reviewed` **2026-12-18**.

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
   review date without that review. New product scope follows WB-SCOPE-01;
   deferred implementation follows WB-FOLLOWUP-01.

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
