#!/usr/bin/env node
// Verify that every operation in the OpenAPI snapshot has at least one request
// in the Postman collection. This keeps the runnable collection and the
// generated contract from drifting apart.
//
// Usage: node scripts/check-postman-openapi.mjs [--strict] [openapi.json] [collection.json]
//
// Without --strict the check reports drift but exits 0, which keeps local
// verification usable while another change is still adding collection
// requests. CI runs the strict form and keeps it advisory until the collection
// catches up.

import fs from "node:fs";

const args = process.argv.slice(2);
const strict = args.includes("--strict");
const files = args.filter((arg) => arg !== "--strict");
const openapiPath = files[0] ?? "tests/snapshots/openapi.json";
const collectionPath =
  files[1] ?? "postman/CustomerHub.postman_collection.json";

const HTTP_METHODS = new Set([
  "get",
  "put",
  "post",
  "delete",
  "patch",
  "options",
  "head",
  "trace",
]);

// `/health` and `/health/ready` are served by the same readiness handler. The
// collection exercises the short form; accept either spelling for coverage.
const equivalentPaths = new Map([["/health/ready", "/health"]]);

// Documentation and static UI routes are not API calls the collection needs to
// make.
const ignoredOperations = new Set(["get /docs"]);

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

function normalizePath(rawUrl) {
  let path = String(rawUrl ?? "");
  const query = path.indexOf("?");
  if (query >= 0) {
    path = path.slice(0, query);
  }

  path = path.replace(/^https?:\/\/[^/]+/i, "");
  // Strip a Postman base URL variable such as {{baseUrl}}.
  path = path.replace(/^\{\{[^}]+\}\}/, "");
  // Normalize an explicit API version prefix used by the app.
  path = path.replace(/^\/api\/v\d+(?=\/|$)/, "");
  // Treat path parameters as position-independent placeholders.
  path = path
    .replace(/:[^/]+/g, "{}")
    .replace(/\{\{[^}]+\}\}/g, "{}")
    .replace(/\{[^}]+\}/g, "{}");

  if (!path.startsWith("/")) {
    path = `/${path}`;
  }
  if (path.length > 1) {
    path = path.replace(/\/+$/, "");
  }

  return path || "/";
}

function requestUrl(request) {
  if (!request.url) {
    return "";
  }
  if (typeof request.url === "string") {
    return request.url;
  }
  if (request.url.raw) {
    return request.url.raw;
  }
  return Array.isArray(request.url.path) ? `/${request.url.path.join("/")}` : "";
}

function collectRequests(items, requests = []) {
  for (const item of items ?? []) {
    if (Array.isArray(item.item)) {
      collectRequests(item.item, requests);
    }
    if (item.request) {
      const request = item.request;
      const method =
        typeof request === "string" ? "get" : String(request.method ?? "get");
      requests.push({
        name: item.name ?? "(unnamed request)",
        method: method.toLowerCase(),
        path: normalizePath(requestUrl(request)),
      });
    }
  }
  return requests;
}

function openApiOperations(document) {
  const operations = [];
  for (const [path, pathItem] of Object.entries(document.paths ?? {})) {
    for (const [method, operation] of Object.entries(pathItem ?? {})) {
      if (!HTTP_METHODS.has(method.toLowerCase())) {
        continue;
      }
      operations.push({
        method: method.toLowerCase(),
        path: normalizePath(path),
        summary: operation?.summary ?? operation?.operationId ?? "",
      });
    }
  }
  return operations;
}

const openapi = readJson(openapiPath);
const collection = readJson(collectionPath);
const requests = collectRequests(collection.item);
const operations = openApiOperations(openapi).filter(
  (operation) =>
    !ignoredOperations.has(`${operation.method} ${operation.path}`),
);
const requestKeys = new Set(
  requests.map((request) => `${request.method} ${request.path}`),
);

const missing = [];
for (const operation of operations) {
  const candidates = [
    operation.path,
    equivalentPaths.get(operation.path),
  ].filter(Boolean);
  const covered = candidates.some((path) =>
    requestKeys.has(`${operation.method} ${path}`),
  );
  if (!covered) {
    missing.push(operation);
  }
}

const operationCount = operations.length;
if (missing.length > 0) {
  const message = `Postman coverage is incomplete: ${operationCount - missing.length}/${operationCount} OpenAPI operations covered.`;
  if (strict) {
    console.error(message);
  } else {
    console.warn(`${message} (report-only)`);
  }
  for (const operation of missing) {
    console.error(`  missing: ${operation.method.toUpperCase()} ${operation.path}`);
  }
  if (strict) {
    process.exit(1);
  }
  process.exit(0);
}

console.log(
  `Postman coverage is complete: ${operationCount}/${operationCount} OpenAPI operations covered by ${requests.length} collection requests.`,
);
