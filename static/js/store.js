import { DEFAULT_SORT, PAGE_SIZE } from "./constants.js";

export { PAGE_SIZE };

/**
 * @typedef {Object} AppState
 * @property {any[]} customers
 * @property {{ total: number, active: number, leads: number, inactive: number }} stats
 * @property {boolean} statsLoaded
 * @property {number | null} trashCount
 * @property {boolean} trashCountLoaded
 * @property {string} query
 * @property {string} status
 * @property {string} sort
 * @property {boolean} deleted
 * @property {number} limit
 * @property {number} offset Number of records currently loaded.
 * @property {number} total
 * @property {boolean} hasMore
 * @property {string | null} nextCursor
 * @property {boolean} loading
 * @property {boolean} loadingMore
 * @property {string | null} error
 * @property {number} requestId
 * @property {AbortController | null} controller
 * @property {string} emptyAction
 * @property {number | null} deletingId
 * @property {string} deletingName
 * @property {number | null} deletingVersion
 * @property {number | null} editingVersion
 * @property {Set<number>} selectedIds
 * @property {number | null} detailId
 * @property {any | null} detailCustomer
 * @property {any[]} detailHistory
 * @property {boolean} detailHistoryLoading
 * @property {string | null} detailHistoryError
 * @property {number | null} detailNextBefore
 * @property {number} detailRequestId
 * @property {AbortController | null} detailController
 */

/** @type {AppState} */
export const state = {
  customers: [],
  stats: { total: 0, active: 0, leads: 0, inactive: 0 },
  statsLoaded: false,
  trashCount: null,
  trashCountLoaded: false,
  query: "",
  status: "all",
  sort: DEFAULT_SORT,
  deleted: false,
  limit: PAGE_SIZE,
  offset: 0,
  total: 0,
  hasMore: false,
  nextCursor: null,
  loading: true,
  loadingMore: false,
  error: null,
  requestId: 0,
  controller: null,
  emptyAction: "add",
  deletingId: null,
  deletingName: "",
  deletingVersion: null,
  editingVersion: null,
  selectedIds: new Set(),
  detailId: null,
  detailCustomer: null,
  detailHistory: [],
  detailHistoryLoading: false,
  detailHistoryError: null,
  detailNextBefore: null,
  detailRequestId: 0,
  detailController: null,
};

export function resetPagination() {
  state.offset = 0;
  state.total = 0;
  state.hasMore = false;
  state.nextCursor = null;
}

export function clearSelection() {
  state.selectedIds = new Set();
}

/**
 * Reset everything that depends on the current query scope.
 */
export function resetView() {
  resetPagination();
  clearSelection();
}
