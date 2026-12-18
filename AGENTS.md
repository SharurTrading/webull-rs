<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Webull Rust Client Guide

This is the coding and review contract for `webull-client`. The repository is an
independent inner client, with the same provider-native boundary as the other
SharurTrading clients.

## Mission and scope

Own Webull protocol and transport. Consumers own trading decisions, canonical
models, risk, accounting, persistence, and presentation. Keep shared infrastructure
independent of product-specific wire models. Never claim coverage from scaffold CI
alone.

The client supports every documented Webull region. The operator uses the
Webull Australia (AU) product catalogue as the product-scope ceiling; see
[docs/product-scope.md](docs/product-scope.md). Each region implements the
intersection of that product list and its own documented capabilities, including
regional endpoints, wire representations, permissions and limits. Regional
differences within an in-scope product family are part of its native contract.
Additional product families, markets and order types require AU availability
before implementation. Product scope declarations do not claim implementation.

API-specific rules are added as the client is built from current provider
documentation. Synthetic fixtures and local loopback servers prove the documented wire
contract; live probes are ignored and read-only until a separately authorized trading
operation is required.

## Non-negotiables

- **WB-BOUNDARY-01:** Depend only on general Rust ecosystem libraries. Never import
  a consuming platform's code, types, rules, credentials, fixtures, or runtime. Keep
  provider semantics in this crate and business policy in its consumer.
- **WB-SCOPE-01:** Support all documented Webull regional deployments with the
  product ceiling defined by the AU catalogue in [docs/product-scope.md](docs/product-scope.md).
  A product binding is available in a region only where both AU and that region's
  provider documentation establish support. Use each region's own documented paths,
  fields, types, operational constraints and limits for that binding. Do not infer
  AU support from US/global/other-regional pages, generic SDK capability, or
  unrelated changelog entries. Options, futures, crypto,
  event contracts, A-share/HK/other markets, and unlisted order types/features
  remain out of scope until official AU product pages and/or the AU changelog list
  them and the scope document is updated. Endpoint and rate-limit infrastructure
  remains region-generic (`Region`, `Environment`, `Endpoints`,
  `RateLimitConfig::for_region`, secure market-stream and trade-event endpoints).
  Refuse a documented unsupported regional capability before sending; retain
  provider permissions and response-only evidence, including accounts outside
  trading scope. Keep regional live and synthetic verification claims distinct.
  Product scope declarations do not claim implementation (WB-FOLLOWUP-01).
- **WB-DECIMAL-01:** Public financial fields use `rust_decimal::Decimal`,
  re-exported as `webull_client::Decimal`. Decode precise decimal wire values from
  their exact text without an intermediate float, using an exact parser such as
  `Decimal::from_str_exact`; never a generic serde path that accepts JSON numbers
  or floats or silently rounds. A value that cannot be represented exactly is a
  decode error. Checked arithmetic reports overflow and division by zero. Quantity,
  money, price, and percentage semantics remain distinct; never silently round
  operator inputs.
- **LAW-INVARIANT:** A supposedly impossible branch is not permission to invent
  a business value or silently abandon work. Exhaustive matches, failed
  conversions and missing required state must not fabricate a side, price,
  quantity, identity, account mode or success merely to satisfy the type checker
  or avoid a panic. Prefer a type or function boundary that makes the invalid
  combination unrepresentable; where it remains representable, report a typed
  invariant failure to the owning caller. A bare `return`, `continue`, `None`,
  `Ok(())`, log-only path or `Default` is not a fix when it disguises that
  failure as absence, success or a benign no-op. Legitimate optional values,
  declared defaults and duplicate/stale outcomes remain valid only when they
  express the operation's actual contract. An "unreachable by construction"
  comment or `debug_assert!` alone does not establish a release-build outcome.
  Review verifies the caller handles the failure explicitly, preserves accepted
  evidence and avoids partial business-state mutation. Test a representable
  failure at its owning boundary and assert its observable outcome and state
  preservation, not merely that it does not panic. Existing violations found
  outside the current change receive a tracked issue with the path and required
  outcome.
- **WB-PROTOCOL-01:** Cite current official provider documentation for wire behavior,
  limits, and error classification. Preserve documented timestamp units, IDs, event
  kinds, and filter semantics. Missing required evidence, malformed financial data,
  and unknown outcome codes never become fabricated defaults. New product families
  require their own documented semantics rather than borrowed assumptions. Do not
  implement speculative products or revenue frameworks.
- **WB-SECRET-01:** Credentials and signing material are redacted and zeroized on
  drop. Never persist or log secrets, signed URLs, authentication payloads, or raw
  sensitive request/response bodies, including dependency trace logs. Errors expose
  safe diagnostics. Callers acquire secrets; the library never loads `.env` files.
  HTTPS/WSS is required except exact loopback fixture hosts. Ignore ambient proxy
  variables; proxy use is explicit. Never ship partner-wide credentials to users.
  The operator-approved dependency boundary in [SECURITY.md](SECURITY.md)
  permits audited transient dependency-owned protocol/parser buffers only;
  the crate zeroizes every sensitive allocation it controls. Production token
  persistence belongs to consumers. Explicitly invoked test-only executables
  may use the operator-enabled, ignored private local token cache; ordinary CI
  and library code must never read or write it.
- **WB-RUNTIME-01:** The caller owns the async runtime. No hidden runtime, blocking
  executor work, or synchronization guard across `.await`. Every task has a named
  owner, cancellation, and joined teardown. Dropping a task handle is not shutdown.
- **WB-ORDER-01:** Callers supply client order IDs; preserve them across acknowledgments,
  queries, errors, and late replies. Never auto-retry a money-moving mutation,
  including after response-body failure, timeout, disconnect, decode failure, or a
  5xx response. Disable dependency retries. Distinguish unsent refusal, documented
  definitive rejection, accepted response, partial success, and ambiguous outcome.
  A timeout does not cancel an order. Consumers resolve uncertainty with venue reads.
- **WB-WITHDRAW-01:** External-wallet withdrawal submission, destination discovery
  or configuration, and withdrawal enable/disable switches are outside this crate's
  scope. Do not add generic endpoint escape hatches or flags that restore these
  capabilities. Read-only withdrawal history, quota/status and account evidence,
  and transfers within the venue remain in scope. Removing client APIs does not
  enforce account permissions: the consuming platform's withdrawal shield also
  requires credentials without withdrawal permission.
- **WB-AUTH-01:** Sign every request with the documented algorithm over the exact
  transmitted path (or documented pathless event form), sorted query and signing
  headers, and exact compact body bytes. HMAC-SHA256 is the default per the
  current SDK. The documented Hong Kong legacy HMAC-SHA1/MD5 dialect is permitted
  only when explicitly configured for HK; never automatically downgrade or retry
  with a different signature algorithm. Required headers, `x-version`, timestamp
  format, and nonce uniqueness
  follow the official documentation; the app secret is never transmitted. Time and
  nonces are injected so signatures are deterministic in tests. Token creation and
  verification use the documented config/create/check flow; invalid, expired, or
  unknown token states are never treated as usable. The library never persists
  tokens; callers may reuse a token explicitly through a validated input.
- **WB-ERROR-01:** Typed errors retain safe HTTP status, venue code, endpoint identity,
  retry timing, and partial-operation evidence. Preserve `Retry-After`, weight/order
  counters, and both legs of cancel/replace results. Unknown future codes do not
  imply definitive rejection. Never erase evidence behind a generic string error.
- **WB-RATE-01:** Documented venue budgets govern every outbound attempt, including
  retries, subscriptions, and control traffic. Client clones share budgets. Every
  client of a venue pool and environment shares one IP pool in the process unless
  given its own; sharing an account scope across clients stays explicit: give each
  client the same account key. Apply provider cooldown evidence. Admission may refuse
  with a typed result before acceptance. Recheck time-sensitive authority immediately
  before sending. Queued expiration returns an outcome and prevents a late send.
  Preserve causal order while promptly servicing cancellation and shutdown. No
  arbitrary account or subscription ceilings.
- **WB-INGRESS-01:** Retain every accepted inbound event in source order without
  fixed queue capacities. Expose queue depth, oldest-item age, and progress as lag
  diagnostics. Backlog or an old timestamp alone is not lost continuity and must not
  trigger dropping, resnapshot, or teardown. Separate market data and execution
  delivery. Report actual sequence gaps, malformed records, and transport loss
  explicitly; never only log and swallow them. Preserve snapshot/update distinctions.
- **WB-LIFECYCLE-01:** Single-writer, generation-tagged lifecycle evidence identifies
  the socket that produced each event. Retire a generation only after its accepted
  prefix drains and its socket tasks join. Reconnect/renewal must expose the boundary;
  no silent continuity claim. Pending requests retain late-answer attribution for
  their semantic lifetime. Cancellation cannot authorize replay on a new socket.
  Ordinary silence never proves failure. Honor documented ping/pong requirements.
- **WB-VALIDATE-01:** Normal CI is deterministic, synthetic, and credential-free.
  Test network failures locally, including truncated responses, partial outcomes,
  delayed replies, rate admission, cancellation, and reconnect overlap. Use controlled
  time for timer behavior. Live probes are ignored, read-only, and explicitly invoked;
  any mutation test needs separate operator authorization and owned cleanup.
- **WB-FOLLOWUP-01:** Complete a discovered follow-up in the same change or track it
  in a repository issue and cite that issue wherever the work is deferred. A deferred
  blocker remains a blocker. Product scope declarations do not claim implementation.
- **PROC-DEP-DECIDE:** A dependency finding is an organization decision before it is
  anything external. Whenever work in any SharurTrading repository finds that a
  dependency — crate, library, framework, toolchain, or service — may be defective,
  unsafe, or wrongly chosen, including any dependency behavior that makes a
  repository's own law impossible to follow (hidden retries that defeat mutation
  rules, hidden runtimes that defeat runtime ownership, silent pooling that defeats
  admission control, or any behavior that compromises secret handling,
  cancellation, or ordering guarantees), the discovering agent files an issue in
  the affected repository — or in the platform repository when the finding spans
  repositories — and does nothing else externally. That issue carries the evidence
  (pinned versions, dependency-source citations, affected rule IDs) and the
  operator's requirements; it does not prescribe an upstream fix. Engagement
  outside the SharurTrading organization — opening, commenting on, or reacting to
  issues or pull requests in any third-party repository — is an operator decision
  under PROC-DECIDE, taken only after the internal issue exists and the
  organization has investigated depth and blast radius. An agent may draft the
  upstream report when the operator asks, but never publishes it: no agent opens
  an out-of-organization issue on its own initiative, no matter how obvious the
  upstream responsibility, how small the fix appears, or how certain the defect.
  If the internal investigation concludes the fault is upstream, the outcome is a
  recommendation recorded on the internal issue, and external filing remains the
  operator's act. Canonical text: SharurPlatform PR #1007.

## Rust coding standards

- **STYLE-MOD-DECLS** — `mod.rs` contains only the copyright header, module
  documentation and attributes, out-of-line module declarations, and re-exports.
  Type definitions, functions, `impl` blocks, constants, statics, macro definitions
  and test bodies belong in focused sibling files. Enforce this for new modules
  and `mod.rs` files changed by the task; do not launch an unrelated repository-wide
  cleanup. If you touch a mod that has not enforced this yet, it is your duty to
  enforce it at the time of implementation.
- Document public APIs, error conditions, cancellation, ordering, ownership, and
  partial-response semantics. Use typed `thiserror` errors at library boundaries.
  Re-export any dependency type named in a public signature (for example `Decimal`
  and `Timestamp`) so consumers can name it without adding that dependency.
- Validate provider identities in newtypes with private fields. Public enums and
  response-only structs that may grow are `#[non_exhaustive]`. Requests use validated
  constructors/builders; use a builder when more than two optional settings exist.
- Borrow inputs unless ownership is required. Keep locks short and named by owner.
- **WB-MAP-01:** Choose a map from its ordering contract. A map whose iteration
  order is part of the protocol or output — signing query and header parameters,
  canonical serialization, deterministic results — uses `BTreeMap`; signing and
  canonicalization paths never use a hash map. An unordered map whose keys are
  provider data or internal identifiers, where hash security is not a concern,
  uses `ahash::AHashMap`; a map whose keys can be chosen by untrusted third-party
  input keeps a collision-resistant hasher. Do not expose hash-map iteration
  order through the public API. Add the `ahash` dependency only with the first map
  that needs it; adding it before a use is an unused dependency.
- No production `unwrap`, `expect`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`,
  assertions, or unsafe code. Tests may assert. No `catch_unwind` as error handling.
- Use `tracing` with credential-safe structured fields. Never log each market tick.
- Organize modules by capability; keep `lib.rs` to documentation and selective
  re-exports. Add a crate only for an actual directed dependency boundary.
- Use Rust 2024 and the pinned toolchain. Deny Clippy pedantic warnings; any lint
  exception is narrow and includes a reason. Never weaken gates to make a change pass.
- **WB-IDIOMS-01:** This copy of the guide governs `webull-client`; its review
  obligation is carried by this rule. New and changed Rust code follows the
  [Rust idioms and patterns review guide](docs/rust-idioms-and-patterns-review.md),
  and review findings cite its check IDs. A reviewer names every pre-existing
  anti-pattern or non-idiomatic idiom the change exposes — inline where it is in
  the diff, in the review summary where it is outside it — so it is fixed or
  opened as a tracked issue (WB-FOLLOWUP-01). Pre-existing code is never
  grandfathered: an allowance or a tracked issue records the idiomatic outcome,
  not permission to keep or repeat the pattern. Review verifies that new code is
  idiomatic, not merely that it compiles. The guide is a pure Rust guide and must
  not be edited or used as a place to store platform-specific rulings; those
  belong in this file, and the guide points here.
- New behavior gets a failing test first; bug fixes reproduce the actual failure.
  Public contract tests live in `tests/`; private unit tests cover parser invariants.
  Property/workload tests use recorded seeds and assert named invariants. Tests must
  prove behavior rather than restate implementation or pin arbitrary performance.
- Authored text uses the MIT-0 SPDX headers demonstrated here. Generated `Cargo.lock`,
  JSON protocol fact snapshots/coverage manifests, and the license text are
  exceptions. Third-party material retains its own terms. Never copy proprietary
  platform material.

## Contribution and review procedure

This repository uses `[BLOCKER]`, `[MAJOR]` and `[MINOR]` review findings; read
FINDING in the Rust idioms guide as MAJOR and NIT as MINOR.

- **WB-DOC-01:** Authored Markdown follows the
  [Markdown style guide](docs/markdown-style-guide.md). Run the pinned Markdown
  linter and its synthetic style-rule tests. Review uses the guide's checklist
  for prose, structure, examples, diagrams and factual accuracy. Repository law,
  imported references and templates retain the structural exceptions documented
  in the guide. Standard Markdown lint still applies.
- **WB-REVIEW-01:** After the initial repository bootstrap, all changes land through
  pull requests into `main`. No force pushes to protected branches. The operator
  initiates review; resolve every finding with an explicit disposition before merge.
  Human review is required for execution semantics, credentials, new dependencies,
  and releases. Report findings as `[BLOCKER]`, `[MAJOR]`, or `[MINOR]` with rule ID,
  file, line, risk, and concrete fix. Blockers and majors require changes.
- **WB-TRIAGE-01:** Every issue has a native type (`Bug`, `Feature`, `Task`), the matching
  kind label (`bug`, `enhancement`, `task`), an organization Priority issue field
  (`Urgent`, `High`, `Medium`, `Low`; default Medium), and one difficulty label
  (`difficulty: hard`, `difficulty: medium`, `difficulty: easy`). Hard covers protocol,
  concurrency, and execution semantics; medium covers specified implementation;
  easy covers mechanical or operator-only work. PRs inherit the linked issue's kind
  and Priority; standalone PRs set both and explain why no issue is linked.
- **WB-ATTRIBUTION-01:** AI-authored GitHub content and commit messages disclose the
  exact model identifier reported by the harness in the human-readable body. Never
  invent a model name or present agent judgment as the account owner's statement.
- **WB-CI-01:** Every PR and main push runs formatting, strict Clippy, public/private
  tests, doctests, rustdoc, package verification, Markdown lint and style-rule
  tests, SPDX, dependency/license/advisory checks, a full-history secret scan,
  and AU changelog freshness
  (`au-changelog`). The weekly schedule (Mondays 06:17 UTC) and manual dispatch run
  the full set, including AU changelog freshness. Rust tests run on Linux.
  No credentialed CI, automated publishing, or trading operations.
- **WB-CHANGELOG-01:** CI compares the latest date heading in the
  [AU changelog](https://developer.webull.com.au/apis/docs/changelog.md) with
  `.github/au-changelog-review.json`; a newer date fails the `au-changelog` job
  until reviewed, and a fetch/config/format failure fails rather than passing. A
  review checks every new entry against
  [docs/product-scope.md](docs/product-scope.md), the
  [rate-limit guide](docs/rate-limits.md), wire semantics, fixtures, and tests,
  then updates product scope, fixtures/tests/implementation, and the review date
  in one reviewed change. The comparison is date-only: edits inside an
  already-reviewed date and same-day changes are not detected, so the periodic
  check is not a continuous guarantee. Do not disable or bypass the check or
  advance `last_reviewed` without that review. Product scope declarations do not
  claim implementation (WB-FOLLOWUP-01).
- **PROC_REVIEW_AGENTS** — If you are reviewing an open github PR, leave inline and outside diff comments (and a summary if needed), the type of comment should depend on if it is possible or suitable to do inline. On each comment attribute your model name in line with WB-ATTRIBUTION-01.
- **PROC-POST_REVIEW** Assess all inline and outside diff comments + summaries. You have final say on what is valid but all comments must be resolved before we can merge due to rulesets.
- **PROC-ISSUE-CLAIM** — When the operator directs an agent to find and solve an issue itself —
  "take an open issue and implement a full fix, then open a PR and stop until reviewed", possibly
  narrowed by a difficulty label — and not when the operator names a specific issue, the agent
  claims the issue before any work begins. Read every comment on the issue — all of them, not
  just the latest — and confirm it is free: no other agent or session has claimed it, and no open
  PR already addresses it. Another agent's claim is never dismissed or worked around; a claim
  stands until its PR merges or the operator releases it. If the issue is free, immediately
  comment on it that it is taken, naming the exact model identifier per PROC-ATTRIB; then
  implement the complete fix and open a PR referencing the issue, and STOP — the turn ends when
  the PR is open. Wait for operator review: do not poll CI or act on its result — a green run is
  not permission to continue — do not merge, and do not start another issue. If the issue is not
  free, choose a different matching issue; if none is free, say so and stop.

## Release gate

`publish = false` remains until an explicitly authorized release PR. Confirm the
package name, public API, dependency licenses, provider terms/branding, synthetic
fixtures, and public-safe Git history before publication. Classify the SemVer impact;
update version, lockfile, and documentation together. Create `CHANGELOG.md` for the
first crates.io release and maintain it for releases; pre-release development changes
are recorded in PR descriptions. Require reviewed PR and post-merge main CI success.
Publish only the exact clean merged commit; annotated version tags are immutable.
No release is implied by repository creation.
