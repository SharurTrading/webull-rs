<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Rate limits and regional defaults

> **Rate limits are not 100% known or consistent between Webull regions.** The
> provider publishes limits per endpoint on separate pages, and those pages
> disagree with one another in places, omit token-authentication limits, and
> document test limits for only some regions. The client defaults described in
> this guide are compiled from the official pages listed under
> [Sources](#sources) and verified on 2026-12-18. Where a provider value is not
> published, the client uses an explicit **US fallback policy** described under
> [US fallback policy](#us-fallback-policy); that policy is a client choice, not
> a provider-published claim. The defaults are not a guarantee of provider
> behavior. Verify the current provider documentation for your region and
> environment, configure `RateLimitConfig` for your venue, and handle HTTP 429
> responses; client-side admission is not a substitute for provider enforcement.

**Scope note:** The tables in this guide are admission budgets, not product
authorization. A rate budget does not imply that a market, order type, endpoint,
permission, or event channel is supported or implemented. The AU catalogue sets
the product ceiling for all regional deployments; see
[docs/product-scope.md](product-scope.md) for the actual implementation status.

## Categories the client applies

`RateLimitConfig` budgets the following request categories.

| Category | Provider requests mapped to it | Scope notes |
| --- | --- | --- |
| `RateLimitKind::MarketData` | Market Data API HTTP (Data API) requests | Shared 60/60s AU data budget. |
| `RateLimitKind::MarketStreaming` | Streaming HTTP subscribe/unsubscribe | Independent 60/60s AU streaming subscription budget. |
| `RateLimitKind::Instruments` | Stock instrument profiles | 60/60s AU production. |
| `RateLimitKind::AccountList` | Account discovery | 10/30s AU production. |
| `RateLimitKind::AccountBalance` | Account balance | 10/30s AU production. |
| `RateLimitKind::AccountPositions` | Account positions | 10/30s AU production. |
| `RateLimitKind::OrderPreview` | Order preview | 15/1s AU production. |
| `RateLimitKind::OrderMutation` | Order place, replace, and cancel requests | Reserved exit capacity shares this budget. |
| `RateLimitKind::OrderQuery` | Order history, open orders, and order detail requests | Shared conservative AU order-query budget. |
| `RateLimitKind::Auth` | Token create and check requests | The client also admits its config request under `Auth`; see below. |

The [AU market-data FAQ](https://developer.webull.com.au/apis/docs/market-data-api/faq.md)
documents separate Data API and streaming subscription budgets. MQTT heartbeat,
connection, and protocol-control traffic follows the documented connection and
protocol requirements rather than consuming that HTTP subscription budget. The
[AU trade overview](https://developer.webull.com.au/apis/docs/trade-api/overview/)
documents instrument, account, preview, mutation, and query rates. The additional
categories use the conservative [US reference](https://developer.webull.com/apis/docs/rate-limits/)
fallback for unpublished regional values, including 30/60s for test deployments.
Production fallback values are 60/60s instruments, 10/30s account list,
2/2s balance and positions, 150/10s preview, and 60/60s streaming subscriptions.
Batch order products remain outside AU scope.

The regional trading overviews also publish the following production budgets.
The table uses the US fallback only for HK's unlisted stock-instrument route.
These budgets describe deployment infrastructure; see the AU product scope for
implemented bindings.

| Region | Instruments | Account list | Balance and positions (each) | Order preview |
| --- | --- | --- | --- | --- |
| US | 60/60s | 10/30s | 2/2s | 150/10s |
| HK | 60/60s (fallback) | 60/60s | 60/60s | 40/10s |
| JP, SG, ZA, EU | 10/30s | 10/30s | 2/2s | 150/10s |
| TH, AU, MY, UK, BR, MX | 60/60s | 10/30s | 10/30s | 15/1s |

The EU stock-instruments overview publishes 10/30s, while its dedicated
rate-limits page publishes 60/60s for production. The client conservatively
uses 10/30s. The same dedicated page publishes 10/30s for account discovery in
both test and production; EU test uses that budget alongside the 30/60s
documented for the other product categories.

## Rolling-window semantics

Each category carries a `RateLimit` of the form `N/Ts`: at most `N` admitted
requests in a trailing window of `T` seconds. This is a rolling window, not a
fixed clock or calendar bucket. A burst of up to `N` admissions can fit at the
start of the window, and capacity returns as older admissions age out.

Admission is the accounting point:

- A `RateLimiter` counts admissions shared across its clones. Independently
  built clients targeting the same normalized REST origin draw from one
  process pool. This includes AU/ZA, US/BR/MX production, and BR/MX test origin
  aliases. Distinct production and test origins have independent pools. Custom
  HTTPS base paths and default-port aliases share the same physical origin's
  history, including a matching built-in origin, without inferring regional
  rate defaults. Unknown origins also share a pool by their physical origin.
  The process retains admissions and cooldown evidence for each configured
  origin even when clients disconnect or are rebuilt. Each policy evaluates
  shared history against its own rolling windows, limits and exit reserve.
  Exact loopback fixture endpoints have private pools by default. A caller can use an explicit
  `ClientBuilder::rate_limiter` to select a particular pool. Separate processes
  have independent budgets.
- Process pools retain history for at least the largest published default
  window (60 seconds) and extend retention when a configured policy needs a
  longer window. If a new policy's longer window overlaps history already
  discarded under earlier retention, admission waits until that history
  becomes irrelevant. A direct probe reports
  `RateLimitReason::HistoryUnavailable` with the required delay. Queued
  requests respect their admission deadlines during that delay.
- Admission is first-in-first-out within each admission class. A direct
  `try_acquire`/`try_acquire_exit` probe refuses while a waiter of the same
  class is queued, so it cannot overtake queued work. The reason in the absence
  of a provider cooldown is `RateLimitReason::QueueBusy`.
- Signed requests wait for admission with a deadline, using the admission
  timeout (the request timeout by default, or
  `ClientBuilder::admission_timeout`). If the deadline expires before
  admission, or a granted permit's deadline expires before the send, the
  request returns `Error::RateLimitExceeded` and sends nothing.
- A permit is held through local pre-send checks and work (including the token
  expiry recheck, signing, and header construction). A local failure or refusal
  drops the uncommitted permit and refunds the window entry. A successful
  `RatePermit::commit` immediately before the outbound send consumes the entry
  and re-anchors it at the commit instant, so the rolling window is measured
  from the commit/send boundary rather than from an early admission. Direct
  `try_acquire`/`try_acquire_exit` probes remain admission-instant.
- `RateLimiter::apply_cooldown` installs a provider `Retry-After` delay on the
  entire pool, including exit requests. A longer active cooldown takes
  precedence. Queued requests remain deadline-aware, and unsent permits are
  checked again at commit. This is a conservative local response to the
  provider's evidence since the AU documentation does not establish a scope
  for every throttle response.
- The client never retries a request automatically, including after admission
  refusal, a deadline, a transport failure, or a provider error. `retry_after`
  on a refusal accounts for the provider cooldown, rolling-window wait, and
  unavailable history delay; it reserves no capacity and estimates no queue
  drain time.

`RateLimit` admission is not a provider guarantee. If the provider returns HTTP
429 or otherwise reports a limit, back off in the caller and re-read the current
provider documentation; do not assume a later response means the limit has
changed.

## Selecting defaults in `ClientBuilder`

`Client::builder(credentials, endpoints)` requires an explicit
[`Endpoints`](../src/core/endpoints.rs) deployment; there is no default region.

- When `Endpoints` was built with `Endpoints::new(region, environment)`, the
  builder starts from `RateLimitConfig::for_region(region, environment)` for
  that region and environment. Default builds share history across the origin
  and environment. They share an exit reserve policy with default builds for
  their region.
- When `Endpoints::custom(...)` is used (fixtures or a custom deployment), the
  builder starts from `RateLimitConfig::default()`, the US production defaults,
  and creates an independent policy over the shared HTTPS origin's admission
  history or a private loopback pool. Custom endpoint configuration has no
  region or environment metadata and uses the documented fallback policy.
- `Endpoints::custom_for_region(...)` explicitly declares a region and
  environment. The builder selects the corresponding regional default budgets
  and shares the normal physical-origin history. Exact loopback fixtures keep
  private pools by default.
- `ClientBuilder::rate_limits(config)` replaces the selected regional defaults
  with an explicit budget and reserve policy while sharing the
  origin's admission history and cooldown. Build the replacement
  from `RateLimitConfig::for_region(region, environment)` when changing only one
  category. `RateLimitConfig::new(...)` accepts the original four categories
  (market data, order mutation, order query, authentication) and initializes the
  other six to the US production fallback. Use the named `with_*` category
  setters for explicit overrides to any category.
- `ClientBuilder::rate_limiter(shared)` takes precedence over the builder's
  regional defaults, `.rate_limits(...)`, and `.max_exit_reserve(...)`. The
  shared limiter keeps its own budgets and maximum exit reserve and is never
  mutated by the builder. Calling `.rate_limits(...)` after `.rate_limiter(...)`
  replaces the supplied limiter with a builder-created policy over the default
  deployment pool where applicable. Calling `.rate_limiter(...)` after
  `.rate_limits(...)` makes the supplied limiter authoritative.
- Setting `ClientBuilder::max_exit_reserve(...)` also selects an independent
  reserve policy while preserving the shared origin's admissions and cooldown.
- `RateLimitConfig::default()` is the US production defaults (`60/60s` market
  data, `600/60s` order mutation, `2/2s` order query, `10/10s` auth) used for
  unqualified custom/unknown endpoints. It is a policy fallback, not a claim about any
  particular venue. Unpublished built-in values use the US defaults for their
  environment; see [US fallback policy](#us-fallback-policy).

See the [README builder example](../README.md#builder-configuration) for a
compilable builder setup and override.

## Confidence legend

Provider documentation is uneven, so the tables below use the following
confidence markers. Unmarked values are documented on a current official
regional API reference page for that environment and category, with
per-second/per-minute wording normalized (for example `15/s` is shown as
`15/1s`, and "600 requests per minute" as `600/60s`).

| Marker | Meaning |
| --- | --- |
| *(unmarked)* | Documented in the regional API reference for that environment. |
| `†` | Conservative minimum of multiple provider-published values; chosen so no published endpoint is knowingly exceeded. |
| `‡` | Safe documented sub-limit where the provider publishes market-dependent limits. |
| `§` | Dedicated rate-limits page chosen over a conflicting overview page; see [Unknowns and conflicts](#unknowns-and-conflicts). |
| `*` | US auth fallback policy: no provider-published token limit was found for HK, JP, or ZA; the client uses US auth `10/10s`. Not a provider-published value. |
| `F` | US fallback policy: value not provider-published; uses US test defaults for non-US/EU test environments or US production defaults for custom/unknown endpoints (`RateLimitConfig::default()`). Not a provider-published value. |

## Production defaults

Production defaults selected by `RateLimitConfig::for_region(Region::*, Environment::Production)`:

| Region | Market data | Order mutation | Order query | Auth |
| --- | --- | --- | --- | --- |
| US | `60/60s`† | `600/60s` | `2/2s` | `10/10s` |
| HK | `600/60s` | `1/1s`‡ | `40/2s` | `10/10s`* |
| JP | `300/60s` | `600/60s` | `2/2s` | `10/10s`* |
| SG | `300/60s` | `600/60s` | `2/2s` | `10/30s` |
| TH | `300/60s` | `15/1s` | `40/2s` | `10/30s` |
| AU | `60/60s` | `15/1s` | `40/2s` | `10/30s` |
| MY | `60/60s` | `15/1s` | `40/2s` | `10/30s` |
| UK | `60/60s` | `15/1s` | `40/2s` | `10/30s` |
| BR | `60/60s` | `15/1s` | `40/2s` | `10/30s` |
| MX | `60/60s` | `15/1s` | `40/2s` | `10/30s` |
| ZA | `300/60s` | `600/60s` | `2/2s` | `10/10s`* |
| EU | `60/60s`§ | `150/10s`§ | `2/2s` | `10/30s` |

`†` US production market data uses the minimum published market-data limit
(`60/60s`); individual US market-data endpoints publish higher limits (stock
ticks and snapshots, for example, publish `300/60s`). The minimum is used so
that a default `MarketData` budget does not knowingly exceed any published
market-data endpoint. This can under-use faster endpoints; override
`MarketData` if your workload is limited to a documented faster endpoint and you
accept that narrower scope.

`‡` HK's order-mutation page documents `15 req/s` for US securities and
`1 req/s` for HK/A-share securities. The client uses the safe `1/1s` limit for
the HK region; override it only when the account's product mix and provider
confirmation support the higher rate.

`§` The EU dedicated rate-limits page states `60/60s` for market data and
`150/10s` for order mutation, while the EU market-data overview and data API
pages state `300/60s` for market data and the EU trade API overview states
`600/60s` for place/replace/cancel. The client uses the dedicated rate-limits
page for both categories; see the conflict note below.

`*` No token create/check limit was found on the reviewed provider pages for HK,
JP, or ZA. Under the US fallback policy, those auth values are the US production
`10/10s` auth limit rather than a provider-published regional value. Their test
auth values follow the US test defaults below.

## Test defaults

Test-environment defaults selected by
`RateLimitConfig::for_region(Region::*, Environment::Test)`. Only US and EU
publish numeric test limits on the reviewed pages; every other region uses the
US test defaults under the US fallback policy (`F`), which is not
provider-published.

| Region | Market data | Order mutation | Order query | Auth |
| --- | --- | --- | --- | --- |
| US | `30/60s` | `30/60s` | `30/60s` | `10/10s` |
| HK | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| JP | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| SG | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| TH | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| AU | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| MY | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| UK | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| BR | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| MX | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| ZA | `30/60s` F | `30/60s` F | `30/60s` F | `10/10s` F |
| EU | `30/60s` | `30/60s` | `30/60s` | `10/30s` |

`F` marks the US test fallback policy for the non-US/EU test rows.
`RateLimitConfig::default()` is the US **production** defaults, used for custom
or unknown endpoints:

| Source | Market data | Order mutation | Order query | Auth |
| --- | --- | --- | --- | --- |
| `RateLimitConfig::default()` / custom/unknown endpoints | `60/60s` F | `600/60s` F | `2/2s` F | `10/10s` F |

The fallback policy is not a provider-published table and can be higher than an
unpublished venue's real limit. Callers using a built-in region/environment with
documented limits should use those values; custom/unknown deployments should
configure `rate_limits` from the provider's current table. See
[US fallback policy](#us-fallback-policy).

## US fallback policy

Where the reviewed provider pages do not publish a region/environment value,
the client does **not** substitute a lower conservative guess. Operator policy
uses the US defaults for that environment as an explicit fallback. This is a
client-side policy, not a provider claim, and it can overestimate an unpublished
venue limit. It applies exactly to:

- **HK, JP, and ZA authentication:** their production auth limit uses the US
  production `10/10s` auth value (`*`), and their test auth uses the US test
  `10/10s` default. Their known market-data, order-mutation, and order-query
  production values stay as listed.
- **Test environments for every region except US and EU:** the US test defaults,
  `30/60s` market data, `30/60s` order mutation, `30/60s` order query, and
  `10/10s` auth (`F`). US and EU test values stay as documented.
- **Custom and unknown endpoints:** `RateLimitConfig::default()` is the US
  production defaults, `60/60s` market data, `600/60s` order mutation, `2/2s`
  order query, and `10/10s` auth (`F`).

No other value uses this fallback: other production values in the table come
from regional API references (including the marked conservative choices), and
EU test values are published. `RateLimitConfig::for_region(region, environment)`
selects the table; `RateLimitConfig::default()` selects US production defaults.

## How these defaults were chosen

The client policy follows published regional values and uses the US fallback
policy for gaps rather than attempting to mirror every endpoint:

- **Regional API references win for market, order, and query budgets.** When a
  regional trade API overview, market-data overview/data-api page, or rate-limits
  page conflicts with an Agent Skills table, the regional API reference value is
  used. The Agent Skills pages for SG, TH, AU, MY, UK, BR, and MX repeat a
  generic-looking table (`300/60s`, `600/60s`, `2/2s`, and `10/30s`). That table
  matches SG but differs from the regional API pages in several other regions;
  the JP Skills page did not publish a rate table.
- **Agent Skills supply auth only where no better source exists.** Auth is
  `10/10s` for US and `10/30s` for EU from their rate-limits pages; the published
  Skills rate tables supply `10/30s` for SG, TH, AU, MY, UK, BR, and MX. HK, JP,
  and ZA have no published token create/check limit on the reviewed pages and
  use the US `10/10s` auth fallback (`*`) under the US fallback policy.
- **EU market data and order mutation use its dedicated rate-limits page.** The dedicated
  page gives `60/60s` market data and `150/10s` order mutation; the EU
  market-data overview and data API state `300/60s` market data, and the EU
  trade API overview states `600/60s` place/replace/cancel. The dedicated page
  is used for both categories.
- **US market data uses the minimum published production limit.** The US
  rate-limits page publishes several production market-data limits; `60/60s` is
  the conservative minimum used by default.
- **HK order mutation uses the safe market-dependent limit.** The HK trading
  page publishes `15 req/s` for US securities and `1 req/s` for HK/A-share
  securities; `1/1s` is used.
- **Test defaults are documented only for US and EU.** The US rate-limits page
  publishes `30/60s` for market data, order mutation, and order query and
  `10/10s` for auth; the EU page publishes `30/60s` for those three categories
  and `10/30s` for auth. Other test environments use the US test defaults under
  the US fallback policy (`F`).
- **US defaults fill unpublished values.** HK/JP/ZA auth uses US `10/10s`;
  non-US/EU test environments use the US test defaults; custom and unknown
  endpoints use `RateLimitConfig::default()`, which is the US production defaults
  (`60/60s`, `600/60s`, `2/2s`, `10/10s`). These are policy fallbacks, not
  provider-published promises. `RateLimitConfig::for_region(...)` is the
  authority for known region/environment values in the tables above.

## Exit-reserve bound

The order-mutation budget can reserve part of its capacity for exit-class
orders (cancellations and closing orders when those routes are added). The
ordinary order-mutation capacity is `order_mutation.max_requests() - reserve`;
exit-class admissions may use the full order-mutation limit.

- The reserve defaults to zero. `RateLimitConfig::with_exit_reserve(reserve)`
  and runtime `RateLimiter::set_exit_reserve(reserve)` require both
  `reserve <= max_exit_reserve` and `reserve < order_mutation.max_requests()`.
  The effective maximum is therefore
  `min(max_exit_reserve, order_mutation.max_requests() - 1)`.
- `max_exit_reserve` defaults to `DEFAULT_MAX_EXIT_RESERVE` (`50`) and is
  configured with `RateLimitConfig::with_max_exit_reserve(...)` or
  `ClientBuilder::max_exit_reserve(...)`. A reserve above the configured maximum
  is rejected with `Error::Configuration(ConfigurationError::ExitReserveExceedsMaximum)`;
  the client never silently clamps it. Lowering the maximum below the current
  reserve is also rejected, and changing the order-mutation limit below the
  current reserve is rejected.
- `ClientBuilder::max_exit_reserve(value)` applies to the reserve policy the
  builder creates, after `.rate_limits(config)`. If the config already carries
  a reserve above `value`, `build` fails rather than clamping; if the builder
  maximum is unset, the config's own maximum survives (normally the default
  `50`, or a custom maximum from `.rate_limits`). A shared limiter installed
  with `.rate_limiter(shared)` keeps its own configured maximum and is not
  mutated by `.max_exit_reserve` or `.rate_limits`.
- The configured maximum can be lower or higher than the order-mutation request
  limit; the reserve is always validated against both, so ordinary
  order-mutation capacity remains positive. There is no arbitrary fixed `50`
  ceiling beyond the configured maximum.

## Unknowns and conflicts

These gaps are the reason the guide says limits are **not 100% known**:

- **No complete provider table exists.** The provider publishes markets, order
  mutation, and order-query limits endpoint by endpoint; no single page maps
  all four client categories for every region and environment. Token limits are
  often absent, and most test environments publish no numeric test table.
- **Agent Skills versus API references.** The Agent Skills pages for SG, TH, AU,
  MY, UK, BR, and MX repeat a generic-looking rate table (`300/60s` market,
  `600/60s` order mutation, `2/2s` order query, `10/30s` auth); the JP Skills
  page exists but did not publish a rate table. The Skills table matches SG but
  conflicts with regional trade/market API pages in several other regions: AU
  market data is `60/60s`, AU order mutation is `15/s`, AU order query is
  `40/2s`, TH market data is `300/60s` with `15/s` order mutation and `40/2s`
  order query, and UK market data is `60/60s`. The client uses the regional API
  references for market/order/query and Skills only for auth where a Skills
  value is published.
- **EU overview/data API versus dedicated rate-limits page.** The EU market-data
  overview and data API pages say `300/60s` for market data, the trade API
  overview says `600/60s` for place/replace/cancel, and the dedicated
  rate-limits page says `60/60s` and `150/10s` respectively. The client uses
  the dedicated rate-limits page for both. Review all three if you depend on
  the higher numbers.
- **US market-data range.** US production market-data endpoints have different
  limits (stock ticks/snapshots are `300/60s`; other market-data endpoints
  publish lower values, including `60/60s`). The default `60/60s` is the
  conservative minimum, not the stock-endpoint limit.
- **HK order-mutation market dependency.** HK publishes `15 req/s` for US
  securities and `1 req/s` for HK/A-share securities. The default `1/1s` is the
  safe sub-limit for the region, not a statement that every HK account has the
  same limit.
- **Auth gaps.** HK, JP, and ZA have no token create/check limit on the reviewed
  pages; `10/10s*` is the US auth fallback policy, not a provider-published
  value. A JP Skills page exists, but it did not publish a token rate table. US
  (`10/10s`) and EU (`10/30s`) token limits come from their rate-limits pages;
  SG, TH, AU, MY, UK, BR, and MX auth limits come from their Skills pages.
- **Test gaps.** Only US and EU publish numeric test limits on the reviewed
  pages. For every other region, the US test defaults (`30/60s`, `30/60s`,
  `30/60s`, `10/10s`) are a policy fallback, not provider-published numbers.
- **US fallback policy is not provider evidence.** `RateLimitConfig::default()`
  is the US production defaults for custom/unknown endpoints, and the fallback
  for unpublished HK/JP/ZA auth and non-US/EU test environments is also the US
  default. Those values are a client policy choice, not a claim about a venue,
  and may overestimate a real limit.
- **Provider limits are per endpoint and can change.** The ten client categories
  cover the implemented AU HTTP routes, grouping related routes conservatively
  where appropriate. A process limiter cannot control activity from other
  processes or devices, or guarantee provider-side account enforcement.
  Re-verify the official pages before relying on any number. Provider 429 and
  account restrictions are authoritative. The client does not automatically retry.

## Sources

Official regional documentation was fetched and checked on 2026-12-18. Under
each docs root below, the endpoint/rate sources used were `sdk` (endpoint
tables), `trade-api/overview`, `market-data-api/overview`, and
`market-data-api/data-api`. For example, the US pages are
[SDK](https://developer.webull.com/apis/docs/sdk),
[trade API overview](https://developer.webull.com/apis/docs/trade-api/overview),
[market data overview](https://developer.webull.com/apis/docs/market-data-api/overview),
and [data API](https://developer.webull.com/apis/docs/market-data-api/data-api).

| Region | Docs root | Rate-limits page | Skills page (auth) |
| --- | --- | --- | --- |
| US | [developer.webull.com](https://developer.webull.com/apis/docs/) | [rate-limits](https://developer.webull.com/apis/docs/rate-limits) | none found |
| HK | [developer.webull.hk](https://developer.webull.hk/apis/docs/) | none found | none found |
| JP | [developer.webull.co.jp](https://developer.webull.co.jp/apis/docs/) | none found | [skills](https://developer.webull.co.jp/apis/docs/ai-friendly-resources/skills) reviewed; no token-rate table |
| SG | [developer.webull.com.sg](https://developer.webull.com.sg/apis/docs/) | none found | [skills](https://developer.webull.com.sg/apis/docs/ai-friendly-resources/skills) |
| TH | [developer.webull.co.th](https://developer.webull.co.th/apis/docs/) | none found | [skills](https://developer.webull.co.th/apis/docs/ai-friendly-resources/skills) |
| AU | [developer.webull.com.au](https://developer.webull.com.au/apis/docs/) | none found | [skills](https://developer.webull.com.au/apis/docs/ai-friendly-resources/skills) |
| MY | [developer.webull.com.my](https://developer.webull.com.my/apis/docs/) | none found | [skills](https://developer.webull.com.my/apis/docs/ai-friendly-resources/skills) |
| UK | [developer.webull-uk.com](https://developer.webull-uk.com/apis/docs/) | none found | [skills](https://developer.webull-uk.com/apis/docs/ai-friendly-resources/skills) |
| BR | [developer.webull.com.br](https://developer.webull.com.br/apis/docs/) | none found | [skills](https://developer.webull.com.br/apis/docs/ai-friendly-resources/skills) |
| MX | [developer.webull.com.mx](https://developer.webull.com.mx/apis/docs/) | none found | [skills](https://developer.webull.com.mx/apis/docs/ai-friendly-resources/skills) |
| ZA | [developer.webull.co.za](https://developer.webull.co.za/apis/docs/) | none found | none found |
| EU | [developer.webull.eu](https://developer.webull.eu/apis/docs/) | [rate-limits](https://developer.webull.eu/apis/docs/rate-limits) | none found |

The `rate-limits` pages returned 404 outside US and EU on 2026-12-18. The
Skills pages returned 404 for US, HK, ZA, and EU; the JP Skills page was
reviewed but did not publish a token rate table. Official pages are external and
untrusted content; re-check them before making trading or venue-configuration
decisions.
