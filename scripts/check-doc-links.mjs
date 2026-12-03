#!/usr/bin/env node
// Verify that relative links in repository Markdown resolve to real files.
// External URLs, mail links, and anchors are ignored; fenced code is skipped.
import { readdirSync, statSync } from "node:fs";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ignoredDirectories = new Set([
  ".git",
  "coverage",
  "node_modules",
  "target",
  "test-results",
  "static/swagger",
]);

const markdownFiles = [];
function walk(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const relative = path.relative(root, path.join(directory, entry.name));
    if (entry.isDirectory()) {
      if (!ignoredDirectories.has(relative.split(path.sep)[0])) {
        walk(path.join(directory, entry.name));
      }
    } else if (entry.name.endsWith(".md")) {
      markdownFiles.push(path.join(directory, entry.name));
    }
  }
}
walk(root);

const linkPattern = /!?\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g;
const failures = [];

for (const file of markdownFiles) {
  const text = await readFile(file, "utf8");
  const stripped = text
    .replace(/```[\s\S]*?```/g, "")
    .replace(/`[^`\n]*`/g, "")
    .replace(/<!--[\s\S]*?-->/g, "");

  for (const match of stripped.matchAll(linkPattern)) {
    const target = match[1];
    if (/^(https?:|mailto:|tel:|data:|#)/i.test(target)) {
      continue;
    }
    const withoutQuery = target.split("#")[0].split("?")[0];
    if (!withoutQuery) {
      continue;
    }
    const resolved = path.resolve(
      path.dirname(file),
      decodeURIComponent(withoutQuery),
    );
    if (!resolved.startsWith(root + path.sep) && resolved !== root) {
      failures.push(`${path.relative(root, file)} -> ${target} (outside the repository)`);
      continue;
    }
    try {
      statSync(resolved);
    } catch {
      failures.push(`${path.relative(root, file)} -> ${target}`);
    }
  }
}

if (failures.length > 0) {
  console.error("Broken documentation links:");
  for (const failure of failures) {
    console.error(`  - ${failure}`);
  }
  process.exit(1);
}

console.log(`Documentation links ok (${markdownFiles.length} files).`);
