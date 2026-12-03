/**
 * @typedef {import("./api-types.js").components["schemas"]["Customer"]} Customer
 * @typedef {import("./api-types.js").components["schemas"]["CustomerList"]} CustomerList
 * @typedef {import("./api-types.js").components["schemas"]["CustomerStats"]} CustomerStats
 * @typedef {import("./api-types.js").components["schemas"]["CustomerEvent"]} CustomerEvent
 */

import { DEFAULT_SORT, PAGE_SIZE } from "./constants.js";

export const API_BASE = "/api/v1";
const TOKEN_KEY = "customerHubToken";

export function getApiToken() {
  try {
    return (
      globalThis.sessionStorage?.getItem(TOKEN_KEY) ??
      globalThis.localStorage?.getItem(TOKEN_KEY) ??
      ""
    );
  } catch {
    return "";
  }
}

/**
 * True when the token is stored in localStorage (survives a browser restart).
 *
 * @returns {boolean}
 */
export function isTokenPersistent() {
  try {
    return Boolean(globalThis.localStorage?.getItem(TOKEN_KEY));
  } catch {
    return false;
  }
}

/**
 * Store or clear the token.
 *
 * @param {string} token
 * @param {{ persist?: boolean }} [options] `persist: false` keeps it in sessionStorage only.
 */
export function setApiToken(token, { persist = true } = {}) {
  const value = String(token ?? "").trim();
  try {
    globalThis.sessionStorage?.removeItem(TOKEN_KEY);
    globalThis.localStorage?.removeItem(TOKEN_KEY);
    if (value) {
      const storage = persist ? globalThis.localStorage : globalThis.sessionStorage;
      storage?.setItem(TOKEN_KEY, value);
    }
  } catch {
    // Private browsing or storage restrictions: the request will still work
    // in no-auth mode, but the token cannot be persisted.
  }
}

export class ApiError extends Error {
  constructor(message, { status = 0, code = "request_failed", requestId = null } = {}) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.requestId = requestId;
  }
}

const REQUEST_TIMEOUT_MS = 20_000;

function requestSignal(signal) {
  if (typeof AbortSignal.timeout !== "function") {
    return signal;
  }
  const timeout = AbortSignal.timeout(REQUEST_TIMEOUT_MS);
  if (!signal) {
    return timeout;
  }
  if (typeof AbortSignal.any === "function") {
    return AbortSignal.any([signal, timeout]);
  }
  return signal;
}

/**
 * @param {string} path
 * @param {{ method?: string, body?: string, headers?: Record<string, string>, signal?: AbortSignal }} [options]
 */
async function performRequest(path, { method = "GET", body, headers = {}, signal } = {}) {
  const token = getApiToken();
  return fetch(path, {
    method,
    signal: requestSignal(signal),
    body,
    headers: {
      Accept: "application/json",
      ...(body ? { "Content-Type": "application/json" } : {}),
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      ...headers,
    },
  });
}

/** @param {Response} response */
async function parseResponse(response) {
  if (response.status === 204) {
    return null;
  }

  let data = null;
  try {
    data = await response.json();
  } catch {
    // A non-JSON error body is handled by the status check below.
  }

  if (!response.ok) {
    throw new ApiError(data?.error || `Request failed with status ${response.status}.`, {
      status: response.status,
      code: data?.code ?? "request_failed",
      requestId: data?.requestId ?? null,
    });
  }

  return data;
}

/**
 * @param {string} path
 * @param {{ method?: string, body?: string, headers?: Record<string, string>, signal?: AbortSignal }} [options]
 */
export async function api(path, options = {}) {
  return parseResponse(await performRequest(path, options));
}

/**
 * Create a key for POST retries. Browsers with `crypto.randomUUID` get a v4
 * UUID; older browsers fall back to random hex.
 */
export function createIdempotencyKey() {
  const cryptoApi = globalThis.crypto;
  if (cryptoApi && typeof cryptoApi.randomUUID === "function") {
    return cryptoApi.randomUUID();
  }

  const bytes = new Uint8Array(16);
  if (cryptoApi && typeof cryptoApi.getRandomValues === "function") {
    cryptoApi.getRandomValues(bytes);
  } else {
    for (let index = 0; index < bytes.length; index += 1) {
      bytes[index] = Math.floor(Math.random() * 256);
    }
  }

  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/**
 * @param {{ q?: string, status?: string, limit?: number, offset?: number, cursor?: string, sort?: string, deleted?: boolean }} params
 */
export function buildCustomerParams({
  q,
  status,
  limit,
  offset,
  cursor,
  sort,
  deleted,
} = {}) {
  const params = new URLSearchParams();
  const query = (q ?? "").trim();

  if (query) params.set("q", query);
  if (status && status !== "all") params.set("status", status);
  params.set("limit", String(limit ?? PAGE_SIZE));

  if (cursor) {
    params.set("cursor", cursor);
  } else {
    params.set("offset", String(offset ?? 0));
  }

  if (sort && sort !== DEFAULT_SORT) params.set("sort", sort);
  if (deleted) params.set("deleted", "true");

  return params;
}

/**
 * @param {{ q?: string, status?: string, limit?: number, offset?: number, cursor?: string, sort?: string, deleted?: boolean, signal?: AbortSignal }} [params]
 * @returns {Promise<CustomerList>}
 */
export function fetchCustomers({
  q,
  status,
  limit,
  offset,
  cursor,
  sort,
  deleted,
  signal,
} = {}) {
  const params = buildCustomerParams({ q, status, limit, offset, cursor, sort, deleted });
  return api(`${API_BASE}/customers?${params.toString()}`, { signal });
}

/**
 * @param {{ q?: string, status?: string, deleted?: boolean, signal?: AbortSignal }} [params]
 * @returns {Promise<CustomerStats>}
 */
export function fetchStats({ q, status, deleted, signal } = {}) {
  const params = new URLSearchParams();
  const query = (q ?? "").trim();
  if (query) params.set("q", query);
  if (status && status !== "all") params.set("status", status);
  if (deleted) params.set("deleted", "true");

  const suffix = params.toString() ? `?${params.toString()}` : "";
  return api(`${API_BASE}/customers/stats${suffix}`, { signal });
}

export function fetchCustomer(id, signal) {
  return api(`${API_BASE}/customers/${id}`, { signal });
}

/**
 * @param {Record<string, any>} payload
 * @param {{ idempotencyKey?: string | null }} [options]
 */
export function createCustomer(payload, { idempotencyKey } = {}) {
  const key = idempotencyKey === null ? null : (idempotencyKey ?? createIdempotencyKey());
  return api(`${API_BASE}/customers`, {
    method: "POST",
    body: JSON.stringify(payload),
    headers: key ? { "Idempotency-Key": key } : {},
  });
}

export function updateCustomer(id, payload, version) {
  return api(`${API_BASE}/customers/${id}`, {
    method: "PATCH",
    body: JSON.stringify(payload),
    headers: version ? { "If-Match": `"${version}"` } : {},
  });
}

export function deleteCustomer(id, version) {
  return api(`${API_BASE}/customers/${id}`, {
    method: "DELETE",
    headers: version ? { "If-Match": `"${version}"` } : {},
  });
}

export function restoreCustomer(id, version) {
  return api(`${API_BASE}/customers/${id}/restore`, {
    method: "POST",
    headers: version ? { "If-Match": `"${version}"` } : {},
  });
}

/**
 * Fetch one page of a customer's audit history, newest first.
 *
 * @param {number} id
 * @param {{ before?: number | null, limit?: number, signal?: AbortSignal }} [options]
 * @returns {Promise<{ events: CustomerEvent[], nextBefore: number | null }>}
 */
export function fetchHistory(id, { before, limit, signal } = {}) {
  const params = new URLSearchParams();
  if (before) params.set("before", String(before));
  if (limit) params.set("limit", String(limit));
  const suffix = params.toString() ? `?${params.toString()}` : "";
  return api(`${API_BASE}/customers/${id}/history${suffix}`, { signal });
}

/**
 * @param {{ action: "delete" | "restore" | "status", ids: number[], status?: string, signal?: AbortSignal }} request
 */
export function bulkCustomers({ action, ids, status, signal }) {
  return api(`${API_BASE}/customers/bulk`, {
    method: "POST",
    body: JSON.stringify({ action, ids, ...(status ? { status } : {}) }),
    signal,
  });
}

/**
 * Import rows from JSON (array or export-shaped objects) or CSV text.
 *
 * @param {unknown} payload
 * @param {{ format?: "json" | "csv", dryRun?: boolean, signal?: AbortSignal }} [options]
 * @returns {Promise<{ created: number, valid: number, failed: Array<{ index: number, error: string }>, dryRun: boolean }>}
 */
export function importCustomers(payload, { format = "json", dryRun = false, signal } = {}) {
  const params = new URLSearchParams();
  if (dryRun) params.set("dryRun", "true");
  const suffix = params.toString() ? `?${params.toString()}` : "";
  const csv = format === "csv";
  return api(`${API_BASE}/customers/import${suffix}`, {
    method: "POST",
    body: csv ? String(payload) : JSON.stringify(payload),
    headers: { "Content-Type": csv ? "text/csv; charset=utf-8" : "application/json" },
    signal,
  });
}

/**
 * Build an export URL for the current scope. The endpoint replies with an
 * attachment, so callers can simply navigate to it.
 *
 * @param {{ format?: "csv" | "json", q?: string, status?: string, deleted?: boolean }} [options]
 */
export function exportCustomersUrl({ format = "csv", q, status, deleted } = {}) {
  const params = new URLSearchParams();
  const query = (q ?? "").trim();
  if (query) params.set("q", query);
  if (status && status !== "all") params.set("status", status);
  if (deleted) params.set("deleted", "true");
  params.set("format", format === "json" ? "json" : "csv");
  return `${API_BASE}/customers/export?${params.toString()}`;
}

/**
 * Download an export through `fetch` so the optional bearer token is sent.
 * Navigating an anchor directly would bypass the Authorization header.
 *
 * @param {{ format?: "csv" | "json", q?: string, status?: string, deleted?: boolean, signal?: AbortSignal }} [options]
 * @returns {Promise<Blob>}
 */
export async function downloadCustomers({
  format = "csv",
  q,
  status,
  deleted,
  signal,
} = {}) {
  const response = await performRequest(
    exportCustomersUrl({ format, q, status, deleted }),
    { signal, headers: { Accept: "text/csv, application/json" } },
  );

  if (!response.ok) {
    // Reuse the JSON error mapping, including 401 for a missing token.
    await parseResponse(response);
  }

  return response.blob();
}
