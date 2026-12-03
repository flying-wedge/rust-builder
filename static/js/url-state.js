import {
  DEFAULT_SORT,
  MAX_QUERY_LENGTH,
  SORT_FIELDS,
  STATUS_VALUES,
} from "./constants.js";

/**
 * @typedef {Object} UrlState
 * @property {string} q
 * @property {string} status
 * @property {string} sort
 * @property {boolean} deleted
 * @property {number} offset
 * @property {string} cursor
 */

const MAX_OFFSET = 1_000_000;

/** @param {string | null | undefined} value */
export function normalizeStatus(value) {
  const status = (value ?? "").trim().toLowerCase();
  return STATUS_VALUES.includes(status) ? status : "all";
}

/** @param {string | null | undefined} value */
export function normalizeSort(value) {
  const raw = (value ?? "").trim();
  if (!raw) {
    return DEFAULT_SORT;
  }

  const descending = raw.startsWith("-");
  const column = (descending ? raw.slice(1) : raw)
    .replace(/([a-z])([A-Z])/g, "$1_$2")
    .toLowerCase();

  if (!SORT_FIELDS.includes(column)) {
    return DEFAULT_SORT;
  }

  return `${descending ? "-" : ""}${column}`;
}

/** @param {string} sort */
export function sortColumn(sort) {
  return normalizeSort(sort).replace(/^-/, "");
}

/** @param {string} sort */
export function sortDescending(sort) {
  return normalizeSort(sort).startsWith("-");
}

/**
 * Toggle a column while keeping the current direction when it is already active.
 * New date columns start descending (newest first); other columns start ascending.
 *
 * @param {string} current
 * @param {string} column
 */
export function toggleSort(current, column) {
  const activeColumn = sortColumn(current);
  const descending = sortDescending(current);

  if (activeColumn === column) {
    return `${descending ? "" : "-"}${column}`;
  }

  const startsDescending = column === "created_at" || column === "updated_at";
  return `${startsDescending ? "-" : ""}${column}`;
}

/** @param {string | null | undefined} value */
export function parseOffset(value) {
  const offset = Number.parseInt(value ?? "0", 10);
  if (!Number.isFinite(offset) || offset <= 0) {
    return 0;
  }
  return Math.min(offset, MAX_OFFSET);
}

/** @param {string | null | undefined} value */
export function isTruthy(value) {
  return value === "true" || value === "1" || value === "yes";
}

/**
 * Read the view state from a location search string. Invalid or unknown values
 * fall back to safe defaults instead of reaching the API.
 *
 * @param {string} [search]
 * @returns {UrlState}
 */
export function readUrlState(search = "") {
  const params = new URLSearchParams(String(search).replace(/^\?/, ""));

  return {
    q: (params.get("q") ?? "").trim().slice(0, MAX_QUERY_LENGTH),
    status: normalizeStatus(params.get("status")),
    sort: normalizeSort(params.get("sort")),
    deleted: isTruthy(params.get("deleted")),
    offset: parseOffset(params.get("offset")),
    cursor: params.get("cursor") ?? "",
  };
}

/**
 * Serialize the view state to a URLSearchParams object. Defaults are omitted
 * so ordinary views keep a clean address.
 *
 * @param {Partial<UrlState>} state
 */
export function buildUrlParams(state = {}) {
  const params = new URLSearchParams();
  const q = (state.q ?? "").trim();

  if (q) {
    params.set("q", q.slice(0, MAX_QUERY_LENGTH));
  }

  const status = normalizeStatus(state.status);
  if (status !== "all") {
    params.set("status", status);
  }

  const sort = normalizeSort(state.sort);
  if (sort !== DEFAULT_SORT) {
    params.set("sort", sort);
  }

  if (state.deleted) {
    params.set("deleted", "true");
  }

  const offset = parseOffset(String(state.offset ?? 0));
  if (offset > 0) {
    params.set("offset", String(offset));
  }

  if (state.cursor && sort === DEFAULT_SORT) {
    params.set("cursor", state.cursor);
  }

  return params;
}

/**
 * @param {Partial<UrlState>} state
 * @returns {string} search string including the leading `?`, or an empty string
 */
export function buildSearch(state = {}) {
  const query = buildUrlParams(state).toString();
  return query ? `?${query}` : "";
}

/**
 * True when two view states would request the same first page and scope.
 *
 * @param {Partial<UrlState>} left
 * @param {Partial<UrlState>} right
 */
export function sameView(left = {}, right = {}) {
  return buildSearch({ ...left, offset: 0, cursor: "" }) ===
    buildSearch({ ...right, offset: 0, cursor: "" });
}
