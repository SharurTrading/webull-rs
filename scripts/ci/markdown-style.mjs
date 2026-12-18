// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

// Repository-specific checks on markdownlint's parsed Markdown. General
// syntax, heading hierarchy, fenced code and same-page links belong to the
// standard markdownlint rules.
import { existsSync, readFileSync, realpathSync, statSync } from "node:fs";
import { basename, dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const root = realpathSync(fileURLToPath(new URL("../../", import.meta.url)));
const workflowBase = "https://github.com/SharurTrading/webull-rs/actions/workflows/";
const alert = /^ {0,3}>\s*\[!(?:NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]\s*$/iu;
const emoji = /\p{Emoji_Presentation}|\p{Extended_Pictographic}\uFE0F/u;

function repositoryPath(path) {
  const value = relative(root, path);
  if (isAbsolute(value) || value === ".." || value.startsWith(`..${sep}`)) {
    return null;
  }
  return value.split(sep).join("/");
}

function authoredDocument(name) {
  if (name === "docs/rust-idioms-and-patterns-review.md") {
    return false;
  }
  return Boolean(name) && (
    basename(name) === "README.md" || name.startsWith("docs/") ||
    name === "CONTRIBUTING.md" || name === "SECURITY.md"
  );
}

function topLevelBlocks(tokens) {
  return tokens.filter((token) =>
    token.level === 0 && token.nesting !== -1 && token.map &&
    token.type !== "inline" &&
    !(token.type === "html_block" && token.content.trim().startsWith("<!--"))
  );
}

function inlineToken(tokens, block) {
  if (block?.type === "paragraph_open") {
    return tokens[tokens.indexOf(block) + 1];
  }
  return undefined;
}

function imageOnly(inline) {
  const children = inline?.children ?? [];
  return children.some((token) => token.type === "image") && children.every((token) =>
    ["image", "link_open", "link_close"].includes(token.type) ||
    (token.type === "text" && !token.content.trim())
  );
}

function pageShape(params, name, tokens, blocks, report) {
  if (name.startsWith("docs/") && basename(name) !== "README.md" &&
      !/^[a-z0-9]+(?:-[a-z0-9]+)*\.md$/u.test(basename(name))) {
    report(1, "Use a lowercase kebab-case document filename.");
  }
  const [title, summary, next] = blocks;
  if (title?.type !== "heading_open" || title.tag !== "h1") {
    report(1, "Start with a level-one title after the license header.");
    return undefined;
  }
  const summaryText = summary?.map ? params.lines[summary.map[0]].trim() : "";
  if (summary?.type !== "blockquote_open" || summary.map[1] - summary.map[0] !== 1 ||
      !/^>\s+(?!\[!)\S/u.test(summaryText) ||
      tokens[tokens.indexOf(summary) + 1]?.type !== "paragraph_open") {
    report(title.map[1], "Follow the title with a one-line blockquote summary.");
    return undefined;
  }
  const badgeRow = name === "README.md" && imageOnly(inlineToken(tokens, next)) ? next : undefined;
  const introduction = badgeRow ? blocks[3] : next;
  const intro = inlineToken(tokens, introduction);
  if (!intro || imageOnly(intro) || !intro.content.trim()) {
    report(summary.map[1], "Follow the summary (and root README badge row) with an introduction.");
  }
  return badgeRow;
}

// Authored headings use ATX syntax. Ignore fenced examples and comments when
// resolving cross-document links; an example heading is not a real anchor.
function headingAnchors(path) {
  const anchors = new Set();
  const counts = new Map();
  let fence;
  let comment = false;
  for (const line of readFileSync(path, "utf8").split(/\r?\n/u)) {
    if (comment || /^\s*<!--/u.test(line)) {
      comment = !line.includes("-->");
      continue;
    }
    const marker = /^ {0,3}(`{3,}|~{3,})(.*)$/u.exec(line);
    if (fence) {
      if (marker && marker[1][0] === fence[0] && marker[1].length >= fence.length &&
          !marker[2].trim()) {
        fence = undefined;
      }
      continue;
    }
    if (marker) {
      fence = marker[1];
      continue;
    }
    const heading = /^ {0,3}#{1,6}\s+(.+?)\s*$/u.exec(line);
    if (!heading) {
      continue;
    }
    // Match GitHub's heading slugs for the guide's plain-text and inline-code
    // headings, including link labels and repeated headings.
    const base = heading[1].replace(/\s+#+$/u, "")
      .replace(/\[([^\]]+)\](?:\([^)]*\)|\[[^\]]*\])/gu, "$1")
      .toLowerCase()
      .replace(/[^\p{Letter}\p{Mark}\p{Number}\p{Connector_Punctuation}\- ]/gu, "")
      .replaceAll(" ", "-");
    if (base) {
      let count = counts.get(base) ?? 0;
      let slug = count ? `${base}-${count}` : base;
      while (anchors.has(slug)) {
        count += 1;
        slug = `${base}-${count}`;
      }
      anchors.add(slug);
      counts.set(base, count + 1);
    }
  }
  return anchors.add("top");
}

function external(destination) {
  return /^(?:[a-z][a-z\d+.-]*:|\/\/)/iu.test(destination);
}

function checkRelativeLink(file, destination, line, report) {
  if (external(destination)) {
    if (!/^(?:https?:\/\/|mailto:)/iu.test(destination)) {
      report(line, `Use a repository-relative link or an explicit external URL: ${destination}`);
    }
    return;
  }
  if (destination.startsWith("#")) {
    return;
  }
  const [path, fragment] = destination.split("#", 2);
  let decodedPath;
  let target;
  let anchor;
  try {
    decodedPath = decodeURIComponent(path);
    target = resolve(dirname(file), decodedPath);
    anchor = fragment ? decodeURIComponent(fragment) : null;
  } catch {
    report(line, `Invalid relative link: ${destination}`);
    return;
  }
  if (!decodedPath || isAbsolute(decodedPath) || repositoryPath(target) === null) {
    report(line, `Use a link relative to this repository: ${destination}`);
  } else if (!existsSync(target) || repositoryPath(realpathSync(target)) === null) {
    report(line, `Repository link target does not exist: ${destination}`);
  } else if (anchor && statSync(target).isFile() && target.endsWith(".md") &&
             !headingAnchors(target).has(anchor)) {
    report(line, `Repository heading anchor does not exist: ${destination}`);
  }
}

function checkContent(params, name, file, tokens, blocks, badgeRow, report) {
  const badges = new Set();
  const badgeInline = inlineToken(tokens, badgeRow);
  for (const token of tokens) {
    if (token.type !== "inline") {
      continue;
    }
    let link;
    const line = token.map ? token.map[0] + 1 : token.lineNumber;
    for (const child of token.children ?? []) {
      const attribute = (key) => child.attrs?.find(([attributeName]) => attributeName === key)?.[1] ?? "";
      if (child.type === "link_open") {
        link = attribute("href");
        checkRelativeLink(file, link, line, report);
      } else if (child.type === "link_close") {
        link = undefined;
      } else if (child.type === "image") {
        const source = attribute("src");
        if (!child.content.trim()) {
          report(line, "Provide descriptive alternative text for images.");
        }
        if (external(source)) {
          const workflow = source.startsWith(workflowBase) ?
            /^([\w.-]+\.ya?ml)\/badge\.svg$/u.exec(source.slice(workflowBase.length))?.[1] : undefined;
          if (name !== "README.md" || token !== badgeInline || badgeRow.map[1] - badgeRow.map[0] !== 1 ||
              !workflow || link !== `${workflowBase}${workflow}` ||
              !existsSync(resolve(root, ".github/workflows", workflow)) || badges.has(workflow)) {
            report(line, "Only one linked status badge per repository workflow is allowed, in a single root README row after the summary.");
          } else {
            badges.add(workflow);
          }
        } else {
          checkRelativeLink(file, source, line, report);
        }
      } else if (child.type === "text" && emoji.test(child.content)) {
        report(line, "Avoid emoji in documentation prose.");
      }
    }
  }

  let previousAlert = false;
  for (const block of blocks) {
    const alerts = block.type === "blockquote_open" ?
      params.lines.slice(...block.map).filter((line) => alert.test(line)) : [];
    if (alerts.length > 1 || (previousAlert && alerts.length)) {
      report(block.map[0] + 1, "Combine related callouts; do not place alerts directly beside each other.");
    }
    previousAlert = alerts.length > 0;
  }
}

export default {
  names: ["WBMD001", "webull-document-style"],
  description: "Webull authored documentation style",
  tags: ["webull", "style"],
  parser: "markdownit",
  function: (params, onError) => {
    const file = resolve(params.name);
    const name = repositoryPath(file);
    if (!authoredDocument(name)) {
      return;
    }
    const tokens = params.parsers.markdownit.tokens;
    const blocks = topLevelBlocks(tokens);
    const report = (lineNumber, detail) => onError({ lineNumber, detail });
    const badgeRow = pageShape(params, name, tokens, blocks, report);
    checkContent(params, name, file, tokens, blocks, badgeRow, report);
  },
};
