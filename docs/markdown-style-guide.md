<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Markdown style guide

> Author clear, scannable Webull client documentation tied to the current code.

This guide covers READMEs throughout the repository, authored guides under
`docs/`, [CONTRIBUTING.md](../CONTRIBUTING.md) and [SECURITY.md](../SECURITY.md).
Apply it to new pages and pages you edit. The repository law in
[AGENTS.md](../AGENTS.md), the imported
[Rust idioms and patterns review guide](rust-idioms-and-patterns-review.md),
and repository templates retain their established layout and license headers.
The repository law governs conflicts.

## At a glance

| Reader's need | Format |
| --- | --- |
| Understand the page's purpose | Title, one-line summary, short introduction |
| Compare endpoints, fields, limits or outcomes | Table with consistent columns |
| Complete ordered work | Numbered steps with one action each |
| Understand a lifecycle, exchange or dependency | Mermaid when it clarifies the text |
| Notice a constraint before acting | GitHub callout next to the relevant action |
| Run a command or copy code | Fenced code block with its language |
| Find the governing detail | Relative link to the page and heading that own it |

## Page shape

Each covered document starts with three elements after the SPDX header.

1. One `#` title.
2. One line of ordinary blockquote text beginning with `>` that summarizes the
   page.
3. A short introduction explaining the audience, subject and ownership boundary.

The root README may place a single row of workflow status badges between its
summary and introduction. A banner, when useful, belongs below the introduction
and uses a local image.

- Use `##` for sections and `###` for their subsections. Keep heading levels
  consecutive and use sentence case, preserving proper nouns, acronyms and code.
- Give headings meaningful names without trailing punctuation. Use real headings
  for structure and bold text for emphasis.
- Leave a blank line before and after each heading, table, list and code block.
- Name guides in lowercase kebab-case, with `README.md` for directory summaries.

## Write for the reader

- Use present tense, active voice, and plain technical language. State the
  observed behavior and explicitly label work that is planned, unsupported,
  deferred or awaiting live verification.
- Preserve provider-native terminology and the names defined in `AGENTS.md`.
  Format types, symbols, paths, commands, flags, statuses and rule IDs as
  `inline code`.
- Explain a fact once. Link to the governing section for shared details.
- Verify changes against the current code or official provider source. A
  formatting change preserves the original technical facts.
- Use descriptive alternative text for every image. Keep image assets in the
  repository. The only remote images are linked GitHub workflow status badges
  in the root README, one per existing workflow. Avoid vanity badges and emoji.

## Tables and lists

Use an **At a glance** table near the start of a page when the reader needs to
compare several parallel facts. Give each column a specific purpose and each
cell a phrase or short sentence. Put extended explanations below the table.

Use a numbered list for a procedure and bullets for unordered facts. Place
prerequisites before the step that needs them. Keep nested lists shallow and
use consistent grammatical forms and punctuation within a list.

## Code and commands

- Fence code and command output with an appropriate language, such as `rust`,
  `toml`, `json`, `sh`, `text`, `mermaid` or `markdown`.
- Use `sh` for shell commands. Make commands copyable without shell prompts
  and state the working directory and prerequisites when they matter.
- Put command output in a separate `text` block. Identify illustrative
  fragments clearly and verify runnable examples against the current code.
- Use only synthetic values for examples, in accordance with `WB-SECRET-01`.

## Callouts

Use an alert alongside the claim or action it affects when the reader may
overlook an important constraint.

| Alert | Purpose |
| --- | --- |
| `[!NOTE]` | Relevant context |
| `[!TIP]` | A practical technique |
| `[!IMPORTANT]` | A requirement or material condition |
| `[!WARNING]` | Risk of incorrect results, lost data or unsafe behavior |
| `[!CAUTION]` | Irreversible action or hard limit |

Combine related caveats into one alert and separate unrelated alerts with
relevant explanation.

```markdown
> [!IMPORTANT]
> A timeout leaves an order's outcome unresolved.
```

## Diagrams

Use Mermaid for a lifecycle or exchange that is clearer as a visual. Choose
`flowchart`, `stateDiagram-v2` or `sequenceDiagram` to match the relationship.
Keep node labels short, quote labels containing spaces or punctuation, and
verify that the diagram renders and agrees with the surrounding prose.

The repository's review procedure illustrates a flowchart with two branches.

```mermaid
flowchart LR
    Draft["Draft change"] --> Review["Operator review"]
    Review -->|Changes requested| Draft
    Review -->|Approved| Merge["Merge"]
```

Keep copyable commands, file lists and parallel facts in code blocks, lists
and tables.

## Links and anchors

Link repository files and headings with relative destinations such as
[regional endpoints](product-scope.md#regional-service-endpoints). Use
descriptive link text and external links for authoritative provider sources.
Keep anchors stable, and update inbound links when a heading moves or changes.
Verify that repository and external links resolve before submitting changes.

## READMEs and guides

A directory README describes its purpose, the responsibilities of the area,
related ownership boundaries, and the types or commands a reader needs. A
guide explains its scope and provides a repeatable method or verification
checklist. Link to existing canonical sections for shared contracts.

Update the documentation alongside the corresponding code or protocol change.

## Checking documentation

Run the pinned Markdown linter and its synthetic style-rule tests from the
repository root.

```sh
npx --yes markdownlint-cli2@0.23.3
node --test tests/ci/markdown_style.test.mjs
```

The [linter configuration](../.markdownlint-cli2.yaml) retains the standard
rules, disables line-length enforcement (`MD013`) for tables and links, and
requires ATX headings (`MD003`). The custom
[`WBMD001` rule](../scripts/ci/markdown-style.mjs) enforces page openings,
document filenames, eligible badge placement, local image targets, emoji
presentation in prose, adjacent alerts, repository link targets and
cross-document Markdown heading anchors. The standard rules check Markdown
syntax, heading hierarchy, fenced languages and same-page fragments.
Fix violations in the document and review any deliberate change to the house
style against this guide.

CI runs both commands in the `markdown` job. The synthetic tests reuse the
pinned linter from the local npm cache after the first command has installed
it. Use a GitHub-compatible Markdown preview to check diagrams, tables and
callouts. Review still verifies sentence case, factual accuracy, meaningful
diagram use, prose quality and external source availability.

## Review checklist

- [ ] The page has a title, one-line summary and introduction.
- [ ] Facts describe current behavior and distinguish verified from deferred work.
- [ ] Headings use sentence case and consecutive levels.
- [ ] Parallel facts use tables and procedures use ordered steps.
- [ ] Fenced examples have a language, valid syntax and synthetic values.
- [ ] Alerts sit next to the affected claims and related caveats are combined.
- [ ] Diagrams clarify the explanation and render correctly.
- [ ] Links and anchors resolve, with shared information in one place.
- [ ] Images have descriptive alternative text and follow the badge policy.
- [ ] Both documentation checks pass.
