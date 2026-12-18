// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const workflow = "https://github.com/SharurTrading/webull-rs/actions/workflows/ci.yml";
const badge = `[![CI workflow status](${workflow}/badge.svg)](${workflow})`;

function page(title, body) {
  return `# ${title}\n\n> A short page summary.\n\nAn introduction to this page.\n\n${body}\n`;
}

function fixture(t, files) {
  const directory = mkdtempSync(join(tmpdir(), "webull-markdown-style-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const write = (name, content) => {
    const path = join(directory, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, content);
  };
  copyFileSync(join(root, ".markdownlint-cli2.yaml"), join(directory, ".markdownlint-cli2.yaml"));
  const rule = "scripts/ci/markdown-style.mjs";
  mkdirSync(join(directory, "scripts/ci"), { recursive: true });
  copyFileSync(join(root, rule), join(directory, rule));
  write(".github/workflows/ci.yml", "name: CI\n");
  for (const [name, content] of Object.entries(files)) {
    write(name, content);
  }
  const result = spawnSync("npx", ["--offline", "--yes", "markdownlint-cli2@0.23.3"], {
    cwd: directory,
    encoding: "utf8",
    timeout: 60_000,
  });
  assert.ifError(result.error);
  return { status: result.status, output: result.stdout + result.stderr };
}

test("house style accepts conforming docs and preserves law and reference exceptions", (t) => {
  const result = fixture(t, {
    "README.md": `# webull-rs\n\n> Regional Webull API client.\n\n${badge}\n\nAn introduction.\n\n[Configure the client](docs/guide.md#configure-client) and [the runtime](docs/guide.md#runtime-worker_count).\n`,
    "docs/guide.md": page("Guide", "## Configure client\n\n[README](../README.md).\n\n![Local diagram](diagram.png)\n\n```text\n# A fake heading\n[not a link](missing.md)\n😀\n```\n\n## Runtime `worker_count`\n\nRuntime configuration."),
    "docs/diagram.png": "synthetic local image fixture",
    "AGENTS.md": "# Repository law\n\nOur original legal shape.\n",
    "docs/rust-idioms-and-patterns-review.md": "# Imported reference\n\nThe original reference layout.\n",
    ".github/pull_request_template.md": "# Change\n\nDescribe your change.\n",
  });
  assert.equal(result.status, 0, result.output);
});

test("house style rejects missing summaries, vanity badges, broken links and adjacent alerts", (t) => {
  const result = fixture(t, {
    "README.md": `# webull-rs\n\n> Regional Webull API client.\n\n[![Version](https://img.shields.io/badge/version-1-blue.svg)](https://example.test/)\n\nIntroduction.\n`,
    "docs/guide.md": page("Guide", "## Configure client\n\nText.\n\n```text\n## Hidden heading\n```"),
    "docs/missing-summary.md": "# Missing summary\n\nIntroduction without a summary.\n",
    "docs/missing-intro.md": "# Missing intro\n\n> Summary.\n\n## Detail\n\nText.\n",
    "docs/Bad_Name.md": page("Bad filename", "Body."),
    "docs/remote-image.md": page("Remote image", "![Remote diagram](https://example.test/diagram.png)"),
    "docs/broken-links.md": page("Broken links", "[Missing file](missing.md) and [missing anchor](guide.md#hidden-heading)."),
    "docs/emoji.md": page("Emoji", "A decorative 😀 in prose."),
    "docs/alerts.md": page("Alerts", "> [!NOTE]\n> Context.\n\n> [!WARNING]\n> Risk."),
  });
  assert.equal(result.status, 1, result.output);
  for (const name of [
    "README.md", "docs/missing-summary.md", "docs/missing-intro.md", "docs/Bad_Name.md",
    "docs/remote-image.md", "docs/broken-links.md", "docs/emoji.md", "docs/alerts.md",
  ]) {
    assert.match(result.output, new RegExp(`${name.replaceAll(".", "\\.")}:[0-9]+.*WBMD`), result.output);
  }
  assert.match(result.output, /Repository link target does not exist: missing\.md/u);
  assert.match(result.output, /Repository heading anchor does not exist: guide\.md#hidden-heading/u);
});

test("house style rejects duplicate and misplaced workflow badges", (t) => {
  const result = fixture(t, {
    "README.md": `# webull-rs\n\n> Regional Webull API client.\n\n${badge} ${badge}\n\nIntroduction.\n\n${badge}\n`,
    "docs/guide.md": page("Guide", badge),
  });
  assert.equal(result.status, 1, result.output);
  for (const name of ["README.md:5", "README.md:9", "docs/guide.md:7"]) {
    assert.match(result.output, new RegExp(`${name.replaceAll(".", "\\.")}.*WBMD`), result.output);
  }
});
