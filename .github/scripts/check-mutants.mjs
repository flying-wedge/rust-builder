#!/usr/bin/env node
// Summarize cargo-mutants outcomes from one or more shards and compare the
// mutation score with .github/mutants-threshold.json.
//
// Usage: node .github/scripts/check-mutants.mjs [artifacts-directory]

import fs from "node:fs";
import path from "node:path";

const root = process.argv[2] ?? "mutants";
const thresholdPath =
  process.argv[3] ?? ".github/mutants-threshold.json";

function walk(directory, files = []) {
  if (!fs.existsSync(directory)) {
    return files;
  }
  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const fullPath = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      walk(fullPath, files);
    } else if (entry.name === "outcomes.json") {
      files.push(fullPath);
    }
  }
  return files;
}

const outcomeFiles = walk(root);
if (outcomeFiles.length === 0) {
  console.log(`No cargo-mutants outcomes.json found under ${root}; skipping.`);
  process.exit(0);
}

const counts = new Map();
for (const file of outcomeFiles) {
  let parsed;
  try {
    parsed = JSON.parse(fs.readFileSync(file, "utf8"));
  } catch (error) {
    console.error(`Could not parse ${file}: ${error.message}`);
    process.exit(1);
  }
  // cargo-mutants <= 26 wrote a top-level array; 27 wraps it in an object.
  const outcomes = Array.isArray(parsed) ? parsed : parsed?.outcomes;
  if (!Array.isArray(outcomes)) {
    console.error(
      `Unexpected outcomes format in ${file}: expected an array or an object with an outcomes array`,
    );
    process.exit(1);
  }
  for (const outcome of outcomes) {
    // Baseline entries are not mutations and must not affect the score.
    if (
      outcome.scenario === "Baseline" ||
      (typeof outcome.scenario === "object" &&
        outcome.scenario !== null &&
        "Baseline" in outcome.scenario)
    ) {
      continue;
    }
    const summary =
      typeof outcome.summary === "string"
        ? outcome.summary
        : JSON.stringify(outcome.summary);
    counts.set(summary, (counts.get(summary) ?? 0) + 1);
  }
}

const caught = counts.get("CaughtMutant") ?? 0;
const missed = counts.get("MissedMutant") ?? 0;
const timeout = counts.get("Timeout") ?? 0;
const tested = caught + missed + timeout;
const score = tested === 0 ? 0 : (caught / tested) * 100;

const threshold = JSON.parse(fs.readFileSync(thresholdPath, "utf8"));
const minimum = Number(threshold.minimumMutationScore ?? 0);
const summary = Object.fromEntries([...counts.entries()].sort());

console.log(`Outcome files: ${outcomeFiles.length}`);
console.log(`Counts: ${JSON.stringify(summary)}`);
console.log(
  `Mutation score: ${score.toFixed(2)}% (${caught}/${tested}; floor ${minimum}%)`,
);

if (tested === 0) {
  console.log("No mutants were tested; nothing to score.");
} else if (score < minimum) {
  const message = `Mutation score ${score.toFixed(2)}% is below the ${minimum}% floor.`;
  if (threshold.advisory === true) {
    console.log(`::warning::${message} (advisory; see ${thresholdPath})`);
  } else {
    console.error(message);
    process.exit(1);
  }
}
