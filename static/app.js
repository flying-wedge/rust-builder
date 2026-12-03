import {
  ApiError,
  bulkCustomers,
  createCustomer,
  deleteCustomer,
  downloadCustomers,
  fetchCustomer,
  fetchCustomers,
  fetchHistory,
  fetchStats,
  getApiToken,
  importCustomers,
  isTokenPersistent,
  restoreCustomer,
  setApiToken,
  updateCustomer,
} from "./js/api.js";
import { bulkOutcomeSummary, chunkIds } from "./js/bulk.js";
import { DEFAULT_SORT, PAGE_SIZE } from "./js/constants.js";
import { renderDetail } from "./js/detail.js";
import { customerName, statusLabels } from "./js/format.js";
import { icon } from "./js/icons.js";
import { render } from "./js/render.js";
import { setSelected, toggleSelected } from "./js/selection.js";
import { clearSelection, resetView, state } from "./js/store.js";
import { applyTheme, getStoredTheme, nextTheme, resolveTheme, storeTheme } from "./js/theme.js";
import {
  buildSearch,
  readUrlState,
  toggleSort,
} from "./js/url-state.js";
import {
  FIELD_ORDER,
  isFormDirty,
  validateApiToken,
  validateCustomer,
} from "./js/validation.js";

const byId = (id) => document.getElementById(id);
const all = (selector) => Array.from(document.querySelectorAll(selector));

/** @type {Record<string, any>} */
const elements = {
  panel: byId("customer-panel"),
  rows: byId("customer-rows"),
  tableWrap: byId("table-wrap"),
  emptyState: byId("empty-state"),
  emptyTitle: byId("empty-title"),
  emptyCopy: byId("empty-copy"),
  emptyAction: byId("empty-action"),
  panelFooter: byId("panel-footer"),
  loadMore: byId("load-more"),
  resultCount: byId("result-count"),
  search: byId("search-input"),
  mobileSort: byId("mobile-sort"),
  addButton: byId("add-customer"),
  importButton: byId("import-button"),
  importFile: byId("import-file"),
  exportMenu: byId("export-menu"),
  statValues: all("[data-stat]"),
  countValues: all("[data-count]"),
  statCards: all("[data-stat-card]"),
  statusButtons: all(".status-filter[data-status]"),
  trashButton: byId("trash-toggle"),
  sortHeaders: all("th[data-sort]"),
  selectAll: byId("select-all"),
  bulkBar: byId("bulk-bar"),
  bulkCount: byId("bulk-count"),
  bulkStatusGroup: byId("bulk-status-group"),
  bulkStatus: byId("bulk-status"),
  bulkStatusApply: byId("bulk-status-apply"),
  bulkDelete: byId("bulk-delete"),
  bulkRestore: byId("bulk-restore"),
  bulkClear: byId("bulk-clear"),
  apiDot: byId("api-dot"),
  apiStatusText: byId("api-status-text"),
  offlineBanner: byId("offline-banner"),
  offlineMessage: byId("offline-message"),
  retryButton: byId("retry-button"),
  customerDialog: byId("customer-dialog"),
  customerForm: byId("customer-form"),
  customerId: byId("customer-id"),
  dialogKicker: byId("dialog-kicker"),
  dialogTitle: byId("dialog-title"),
  firstName: byId("first-name"),
  lastName: byId("last-name"),
  email: byId("email"),
  phone: byId("phone"),
  company: byId("company"),
  status: byId("status"),
  notes: byId("notes"),
  formError: byId("form-error"),
  saveButton: byId("save-button"),
  saveLabel: document.querySelector("#save-button .button-label"),
  discardWarning: byId("discard-warning"),
  keepEditing: byId("keep-editing"),
  discardChanges: byId("discard-changes"),
  deleteDialog: byId("delete-dialog"),
  deleteName: byId("delete-name"),
  confirmDelete: byId("confirm-delete"),
  detailDialog: byId("detail-drawer"),
  detailBody: byId("detail-body"),
  detailKicker: byId("detail-kicker"),
  detailHeading: byId("detail-heading"),
  detailCopy: byId("detail-copy"),
  detailEdit: byId("detail-edit"),
  detailDelete: byId("detail-delete"),
  detailRestore: byId("detail-restore"),
  themeToggle: byId("theme-toggle"),
  themeLabel: document.querySelector("#theme-toggle .theme-toggle-label"),
  themeIcon: document.querySelector("#theme-toggle .theme-toggle-icon"),
  tokenButton: byId("token-button"),
  tokenDialog: byId("token-dialog"),
  tokenForm: byId("token-form"),
  tokenInput: byId("api-token"),
  tokenClear: byId("token-clear"),
  tokenSave: byId("token-save"),
  tokenPersist: byId("token-persist"),
  tokenError: byId("token-error"),
  liveRegion: byId("live-region"),
  toastRegion: byId("toast-region"),
};

const FIELD_ERROR_IDS = {
  firstName: "first-name-error",
  lastName: "last-name-error",
  email: "email-error",
  phone: "phone-error",
  company: "company-error",
  status: "status-error",
  notes: "notes-error",
};

const FIELD_ELEMENTS = {
  firstName: elements.firstName,
  lastName: elements.lastName,
  email: elements.email,
  phone: elements.phone,
  company: elements.company,
  status: elements.status,
  notes: elements.notes,
};

let searchTimer = null;
/** @type {BroadcastChannel | null} */
let crossTabChannel = null;
/** @type {Record<string, string>} */
let formSnapshot = {};
let bulkBusy = false;
/** @type {"light" | "dark" | null} */
let themePreference = null;
/** @type {"light" | "dark"} */
let currentTheme = "light";

/* ------------------------------------------------------------------ */
/* Status, theme, offline and announcements                            */
/* ------------------------------------------------------------------ */

function setApiStatus(online) {
  elements.apiDot?.classList.toggle("is-online", online);
  elements.apiDot?.classList.toggle("is-offline", !online);
  if (elements.apiStatusText) {
    elements.apiStatusText.textContent = online
      ? "API connected"
      : navigator.onLine === false
        ? "Offline — check connection"
        : "API connection issue";
  }
}

function showOffline(visible, message) {
  if (!elements.offlineBanner) return;
  elements.offlineBanner.hidden = !visible;
  if (visible && message && elements.offlineMessage) {
    elements.offlineMessage.textContent = message;
  }
}

function isNetworkError(error) {
  return error?.name === "TypeError" || error instanceof TypeError || navigator.onLine === false;
}

function announce(message) {
  if (!elements.liveRegion) return;
  elements.liveRegion.textContent = "";
  window.setTimeout(() => {
    elements.liveRegion.textContent = message;
  }, 30);
}

function prefersDark() {
  return Boolean(window.matchMedia?.("(prefers-color-scheme: dark)")?.matches);
}

function updateThemeControls() {
  const dark = currentTheme === "dark";
  elements.themeToggle?.setAttribute("aria-pressed", dark ? "true" : "false");
  if (elements.themeToggle) {
    elements.themeToggle.setAttribute(
      "aria-label",
      dark ? "Switch to light mode" : "Switch to dark mode",
    );
  }
  if (elements.themeLabel) {
    elements.themeLabel.textContent = dark ? "Light mode" : "Dark mode";
  }
  if (elements.themeIcon) {
    elements.themeIcon.replaceChildren(icon(dark ? "sun" : "moon"));
  }
  const meta = document.querySelector('meta[name="theme-color"]');
  meta?.setAttribute("content", dark ? "#0f111c" : "#5a57d6");
}

function setTheme(theme, { persist = false } = {}) {
  currentTheme = theme === "dark" ? "dark" : "light";
  applyTheme(currentTheme);
  if (persist) {
    themePreference = currentTheme;
    storeTheme(currentTheme, window.localStorage);
  }
  updateThemeControls();
}

function initTheme() {
  themePreference = getStoredTheme(window.localStorage);
  setTheme(resolveTheme(themePreference, prefersDark()));
  const media = window.matchMedia?.("(prefers-color-scheme: dark)");
  media?.addEventListener?.("change", (event) => {
    if (!themePreference) {
      setTheme(resolveTheme(null, event.matches));
    }
  });
}

function openTokenDialog() {
  if (!elements.tokenDialog) {
    return;
  }
  elements.tokenInput.value = getApiToken();
  if (elements.tokenPersist) {
    elements.tokenPersist.checked = isTokenPersistent();
  }
  elements.tokenInput.removeAttribute("aria-invalid");
  elements.tokenError.hidden = true;
  elements.tokenError.textContent = "";
  openDialog(elements.tokenDialog, elements.tokenButton);
  elements.tokenInput.focus();
}

function saveTokenFromDialog(event) {
  event.preventDefault();
  const token = elements.tokenInput.value.trim();
  const tokenError = validateApiToken(token);
  if (tokenError) {
    elements.tokenError.textContent = tokenError;
    elements.tokenError.hidden = false;
    elements.tokenInput.setAttribute("aria-invalid", "true");
    elements.tokenInput.focus();
    return;
  }
  setApiToken(token, { persist: elements.tokenPersist?.checked ?? true });
  elements.tokenDialog.close();
  showToast(token ? "API token saved." : "API token cleared.");
  loadCustomers({ refreshStats: true });
}

function clearToken() {
  setApiToken("");
  elements.tokenInput.value = "";
  elements.tokenError.hidden = true;
  elements.tokenDialog.close();
  showToast("API token cleared.");
  loadCustomers({ refreshStats: true });
}

/* ------------------------------------------------------------------ */
/* URL state                                                           */
/* ------------------------------------------------------------------ */

function currentUrlSearch() {
  // Offset is the source of truth for a shared/reloaded view. Encoding the
  // next cursor here would make a refresh load only the next page instead of
  // the pages the user has already accumulated.
  return buildSearch({
    q: state.query,
    status: state.status,
    sort: state.sort,
    deleted: state.deleted,
    offset: state.offset,
    cursor: "",
  });
}

function syncUrl({ push = false } = {}) {
  const search = currentUrlSearch();
  const url = `${window.location.pathname}${search}${window.location.hash}`;
  if (push) {
    window.history.pushState({}, "", url);
  } else {
    window.history.replaceState({}, "", url);
  }
}

function applyUrlState(urlState) {
  state.query = urlState.q;
  state.status = urlState.status;
  state.sort = urlState.sort;
  state.deleted = urlState.deleted;
  state.limit = PAGE_SIZE;
  state.offset = urlState.offset;
  state.nextCursor = urlState.cursor || null;
  state.customers = [];
  state.total = 0;
  state.hasMore = false;
  state.loading = true;
  state.error = null;
  clearSelection();
  if (elements.search) {
    elements.search.value = state.query;
  }
}

function handlePopState() {
  const urlState = readUrlState(window.location.search);
  applyUrlState(urlState);
  closeDetail();
  render(elements, state);
  loadCustomers({
    initial: true,
    restoreOffset: urlState.offset,
    restoreCursor: urlState.cursor,
  });
}

/* ------------------------------------------------------------------ */
/* Cross-tab consistency                                               */
/* ------------------------------------------------------------------ */

function initCrossTabSync() {
  if (typeof BroadcastChannel !== "function") {
    return;
  }
  crossTabChannel = new BroadcastChannel("customer-hub");
  crossTabChannel.addEventListener("message", (event) => {
    if (event.data === "customers-changed") {
      loadCustomers({ refreshStats: true });
    }
  });
}

function notifyCustomersChanged() {
  crossTabChannel?.postMessage("customers-changed");
}

/* ------------------------------------------------------------------ */
/* Loading customers                                                   */
/* ------------------------------------------------------------------ */

function canUseCursor() {
  return state.sort === DEFAULT_SORT && Boolean(state.nextCursor);
}

function normalizeStats(stats) {
  return {
    total: Number(stats?.total) || 0,
    active: Number(stats?.active) || 0,
    leads: Number(stats?.leads) || 0,
    inactive: Number(stats?.inactive) || 0,
  };
}

function mergeCustomers(existing, incoming) {
  const seen = new Set(existing.map((customer) => customer.id));
  return [...existing, ...incoming.filter((customer) => !seen.has(customer.id))];
}

async function fetchPagesUpTo(targetOffset, signal) {
  const cap = Math.min(Math.max(targetOffset, state.limit), state.limit * 40);
  let collected = [];
  let offset = 0;
  let last;

  while (true) {
    const page = await fetchCustomers({
      q: state.query,
      status: state.status,
      sort: state.sort,
      deleted: state.deleted,
      limit: state.limit,
      offset,
      signal,
    });

    last = page;
    const incoming = Array.isArray(page?.customers) ? page.customers : [];
    collected = mergeCustomers(collected, incoming);

    if (collected.length >= targetOffset || !page?.hasMore || incoming.length === 0) {
      break;
    }

    offset += Number(page.limit) || state.limit;
    if (offset >= cap) {
      break;
    }
  }

  return {
    ...(last ?? {}),
    customers: collected,
    offset: 0,
  };
}

async function loadCustomers({
  initial = false,
  append = false,
  restoreOffset = 0,
  restoreCursor = "",
  refreshStats = false,
} = {}) {
  const requestId = ++state.requestId;
  state.controller?.abort();
  const controller = new AbortController();
  state.controller = controller;

  state.error = null;
  if (initial) {
    state.loading = true;
  }
  if (append) {
    state.loadingMore = true;
  }
  elements.panel?.classList.add("is-busy");
  elements.panel?.setAttribute("aria-busy", "true");

  try {
    let listPromise;

    if (!append && restoreOffset > 0) {
      listPromise = fetchPagesUpTo(restoreOffset, controller.signal);
    } else {
      const baseOffset = append ? state.customers.length : 0;
      const cursor = !append && restoreOffset === 0 ? restoreCursor : append && canUseCursor() ? state.nextCursor : "";

      listPromise = fetchCustomers({
        q: state.query,
        status: state.status,
        sort: state.sort,
        deleted: state.deleted,
        limit: state.limit,
        offset: baseOffset,
        cursor: cursor || "",
        signal: controller.signal,
      });
    }

    const shouldRefreshTrash =
      !state.deleted && (refreshStats || initial || !state.trashCountLoaded);
    const trashPromise = shouldRefreshTrash
      ? fetchStats({ deleted: true, signal: controller.signal }).catch(() => null)
      : Promise.resolve(null);

    const [listResult, trashResult] = await Promise.allSettled([listPromise, trashPromise]);
    if (listResult.status === "rejected") {
      throw listResult.reason;
    }

    const list = listResult.value;
    if (requestId !== state.requestId) {
      return;
    }

    // Facets always describe the search/trash scope, so the list response is enough.
    const statusCounts = list?.statusCounts ?? state.stats;

    if (requestId !== state.requestId) {
      return;
    }

    const incoming = Array.isArray(list?.customers) ? list.customers : [];
    if (append) {
      state.customers = mergeCustomers(state.customers, incoming);
    } else {
      state.customers = incoming;
    }

    state.stats = normalizeStats(statusCounts);
    state.statsLoaded = true;
    state.total = Number(list?.total) || 0;
    state.limit = Number(list?.limit) || state.limit;
    state.offset = state.customers.length;
    state.hasMore = Boolean(list?.hasMore);
    state.nextCursor = list?.nextCursor ?? null;
    state.loading = false;
    state.loadingMore = false;

    if (state.deleted) {
      state.trashCount = state.stats.total;
      state.trashCountLoaded = true;
    } else if (trashResult.status === "fulfilled" && trashResult.value) {
      state.trashCount = Number(trashResult.value.total) || 0;
      state.trashCountLoaded = true;
    }

    state.selectedIds = new Set(
      Array.from(state.selectedIds).filter((id) =>
        state.customers.some((customer) => Number(customer.id) === id),
      ),
    );

    setApiStatus(true);
    showOffline(false);
    render(elements, state);
    syncUrl();
  } catch (error) {
    if (error?.name === "AbortError" || requestId !== state.requestId) {
      return;
    }

    state.loading = false;
    state.loadingMore = false;
    state.error =
      error instanceof Error ? error.message : "The customer list could not be loaded.";
    setApiStatus(false);
    if (error instanceof ApiError && error.status === 401) {
      state.error = "The server requires an API token. Open “API token” in the footer to set it.";
      openTokenDialog();
    } else if (isNetworkError(error)) {
      showOffline(true, "Can’t reach the API. Check your connection, then retry.");
    }
    render(elements, state);
  } finally {
    if (requestId === state.requestId) {
      elements.panel?.classList.remove("is-busy");
      elements.panel?.setAttribute("aria-busy", "false");
    }
  }
}

/* ------------------------------------------------------------------ */
/* Filtering / sorting / pagination                                   */
/* ------------------------------------------------------------------ */

function resetForNewView() {
  resetView();
  hideDiscardWarning();
}

function applySearch({ push = false } = {}) {
  const query = elements.search.value.trim();
  if (query === state.query) {
    return;
  }
  state.query = query;
  resetForNewView();
  render(elements, state);
  syncUrl({ push });
  loadCustomers();
}

function setStatusFilter(status) {
  state.status = status;
  resetForNewView();
  render(elements, state);
  syncUrl({ push: true });
  loadCustomers();
}

function setTrashMode(deleted) {
  if (state.deleted === deleted) {
    return;
  }
  state.deleted = deleted;
  resetForNewView();
  closeDetail();
  render(elements, state);
  syncUrl({ push: true });
  loadCustomers({ refreshStats: true });
}

function applySorting(column) {
  state.sort = toggleSort(state.sort, column);
  resetForNewView();
  render(elements, state);
  syncUrl({ push: true });
  loadCustomers();
}

function clearFilters({ keepTrash = true } = {}) {
  state.query = "";
  state.status = "all";
  if (!keepTrash) {
    state.deleted = false;
  }
  resetForNewView();
  if (elements.search) {
    elements.search.value = "";
  }
  render(elements, state);
  syncUrl({ push: true });
  loadCustomers();
}

function loadMore() {
  if (!state.hasMore || state.loadingMore) {
    return;
  }
  syncUrl({ push: true });
  loadCustomers({ append: true });
}

/* ------------------------------------------------------------------ */
/* Toasts                                                              */
/* ------------------------------------------------------------------ */

/**
 * @param {string} message
 * @param {"success" | "error"} [type]
 * @param {{ actionLabel?: string, onAction?: () => unknown, duration?: number }} [options]
 */
function showToast(message, type = "success", { actionLabel, onAction, duration } = {}) {
  if (!elements.toastRegion) {
    return;
  }

  const toast = document.createElement("div");
  toast.className = `toast toast-${type}`;
  toast.setAttribute("role", type === "error" ? "alert" : "status");

  const iconElement = document.createElement("span");
  iconElement.className = "toast-icon";
  iconElement.setAttribute("aria-hidden", "true");
  iconElement.append(icon(type === "error" ? "cross" : "check"));

  const copy = document.createElement("span");
  copy.className = "toast-copy";
  copy.textContent = message;

  toast.append(iconElement, copy);

  let timeoutId = null;
  const remove = () => {
    if (timeoutId) {
      window.clearTimeout(timeoutId);
      timeoutId = null;
    }
    toast.classList.remove("is-visible");
    toast.classList.add("is-leaving");
    window.setTimeout(() => toast.remove(), 220);
  };

  if (actionLabel && typeof onAction === "function") {
    const action = document.createElement("button");
    action.type = "button";
    action.className = "toast-action";
    action.textContent = actionLabel;
    action.addEventListener("click", async () => {
      action.disabled = true;
      try {
        await onAction();
      } finally {
        remove();
      }
    });
    toast.append(action);
  }

  elements.toastRegion.append(toast);
  window.requestAnimationFrame(() => toast.classList.add("is-visible"));
  timeoutId = window.setTimeout(remove, duration ?? (actionLabel ? 8_000 : 4_500));
}

/* ------------------------------------------------------------------ */
/* Dialogs and form                                                    */
/* ------------------------------------------------------------------ */

function openDialog(dialog, trigger) {
  if (!dialog) return;
  dialog.__trigger = trigger ?? document.activeElement;
  if (!dialog.open) {
    dialog.showModal();
  }
}

function restoreDialogFocus(dialog) {
  const trigger = dialog?.__trigger;
  if (dialog) {
    dialog.__trigger = null;
  }
  if (trigger instanceof HTMLElement && trigger.isConnected) {
    trigger.focus();
  }
}

function hideFormError() {
  elements.formError.hidden = true;
  elements.formError.textContent = "";
}

function showFormError(error) {
  elements.formError.textContent =
    error instanceof Error ? error.message : "The customer could not be saved.";
  elements.formError.hidden = false;
}

/** @returns {Record<string, string>} */
function serializeForm() {
  /** @type {Record<string, string>} */
  const values = {};
  for (const [key, value] of new FormData(elements.customerForm).entries()) {
    values[key] = typeof value === "string" ? value : "";
  }
  return values;
}

function clearFieldError(field) {
  const input = FIELD_ELEMENTS[field];
  const target = byId(FIELD_ERROR_IDS[field]);
  input?.removeAttribute("aria-invalid");
  if (target) {
    target.hidden = true;
    target.textContent = "";
  }
}

function clearFieldErrors() {
  for (const field of FIELD_ORDER) {
    clearFieldError(field);
  }
}

function showFieldErrors(errors) {
  for (const [field, message] of Object.entries(errors)) {
    const input = FIELD_ELEMENTS[field];
    const target = byId(FIELD_ERROR_IDS[field]);
    input?.setAttribute("aria-invalid", "true");
    if (target) {
      target.textContent = message;
      target.hidden = false;
    }
  }
}

function focusFirstError(errors) {
  const field = FIELD_ORDER.find((name) => errors[name]);
  FIELD_ELEMENTS[field]?.focus();
}

function hideDiscardWarning() {
  if (elements.discardWarning) {
    elements.discardWarning.hidden = true;
  }
}

function attemptCloseCustomerDialog() {
  if (isFormDirty(serializeForm(), formSnapshot, FIELD_ORDER)) {
    if (elements.discardWarning) {
      elements.discardWarning.hidden = false;
    }
    elements.keepEditing?.focus();
    return;
  }
  elements.customerDialog.close();
}

function openCreateDialog(trigger) {
  elements.customerForm.reset();
  elements.customerId.value = "";
  state.editingVersion = null;
  elements.dialogKicker.textContent = "New record";
  elements.dialogTitle.textContent = "Add customer";
  elements.saveLabel.textContent = "Save customer";
  hideFormError();
  clearFieldErrors();
  hideDiscardWarning();
  formSnapshot = serializeForm();
  openDialog(elements.customerDialog, trigger);
  elements.firstName.focus();
}

function openEditDialog(customer, trigger) {
  elements.customerForm.reset();
  elements.customerId.value = String(customer.id);
  state.editingVersion = Number(customer.version) || null;
  elements.firstName.value = customer.firstName ?? "";
  elements.lastName.value = customer.lastName ?? "";
  elements.email.value = customer.email ?? "";
  elements.phone.value = customer.phone ?? "";
  elements.company.value = customer.company ?? "";
  elements.status.value = Object.hasOwn(statusLabels, customer.status) ? customer.status : "lead";
  elements.notes.value = customer.notes ?? "";
  elements.dialogKicker.textContent = `Customer #${customer.id}`;
  elements.dialogTitle.textContent = "Edit customer";
  elements.saveLabel.textContent = "Save changes";
  hideFormError();
  clearFieldErrors();
  hideDiscardWarning();
  formSnapshot = serializeForm();
  openDialog(elements.customerDialog, trigger);
  elements.firstName.focus();
}

function setButtonLoading(button, loading) {
  button?.classList.toggle("is-loading", loading);
  if (button) {
    button.disabled = loading;
  }
}

async function handleFormSubmit(event) {
  event.preventDefault();

  const values = serializeForm();
  const result = validateCustomer(values);
  clearFieldErrors();

  if (!result.valid) {
    showFieldErrors(result.errors);
    focusFirstError(result.errors);
    hideFormError();
    announce("Please fix the highlighted fields.");
    return;
  }

  /** @type {Record<string, any>} */
  const payload = {};
  for (const [key, value] of Object.entries(values)) {
    payload[key] = typeof value === "string" ? value.trim() : value;
  }

  const id = elements.customerId.value;
  const editing = Boolean(id);

  hideFormError();
  hideDiscardWarning();
  setButtonLoading(elements.saveButton, true);

  try {
    if (editing) {
      await updateCustomer(id, payload, state.editingVersion);
    } else {
      await createCustomer(payload);
    }

    elements.customerDialog.close();
    elements.customerForm.reset();
    formSnapshot = serializeForm();
    state.editingVersion = null;
    setApiStatus(true);
    showOffline(false);
    showToast(editing ? "Customer updated." : "Customer added.");
    announce(editing ? "Customer updated." : "Customer added.");
    notifyCustomersChanged();
    await loadCustomers({ refreshStats: true });
  } catch (error) {
    showFormError(error);
    if (error instanceof ApiError && error.code === "version_conflict") {
      await loadCustomers();
      try {
        const current = await fetchCustomer(id);
        state.editingVersion = Number(current.version) || null;
      } catch {
        // The customer may have been deleted; the next save will surface that.
      }
    }
  } finally {
    setButtonLoading(elements.saveButton, false);
  }
}

/* ------------------------------------------------------------------ */
/* Soft delete, restore and detail drawer                              */
/* ------------------------------------------------------------------ */

function openDeleteDialog(customer, trigger) {
  state.deletingId = Number(customer.id);
  state.deletingName = customerName(customer);
  state.deletingVersion = Number(customer.version) || null;
  elements.deleteName.textContent = state.deletingName;
  openDialog(elements.deleteDialog, trigger);
}

async function restoreCustomerById(id, name) {
  try {
    await restoreCustomer(id);
    showToast(`${name} restored.`);
    announce(`${name} restored.`);
    notifyCustomersChanged();
    await loadCustomers({ refreshStats: true });
  } catch (error) {
    showToast(
      error instanceof Error ? error.message : "The customer could not be restored.",
      "error",
    );
  }
}

async function handleDelete() {
  if (!state.deletingId) {
    return;
  }

  const id = state.deletingId;
  const name = state.deletingName;
  const version = state.deletingVersion;
  setButtonLoading(elements.confirmDelete, true);

  try {
    await deleteCustomer(id, version);
    elements.deleteDialog.close();
    state.deletingId = null;
    state.deletingVersion = null;
    showToast(`Moved ${name} to trash.`, "success", {
      actionLabel: "Undo",
      onAction: () => restoreCustomerById(id, name),
    });
    announce(`${name} moved to trash. Undo is available in the notification.`);
    notifyCustomersChanged();
    await loadCustomers({ refreshStats: true });
  } catch (error) {
    showToast(
      error instanceof Error ? error.message : "The customer could not be moved to trash.",
      "error",
    );
  } finally {
    setButtonLoading(elements.confirmDelete, false);
  }
}

async function openDetail(customer, trigger) {
  state.detailId = Number(customer.id);
  state.detailCustomer = customer;
  state.detailHistory = [];
  state.detailHistoryLoading = true;
  state.detailHistoryError = null;
  state.detailNextBefore = null;
  elements.detailHeading.textContent = `${customerName(customer)} details`;
  renderDetail(elements, state);
  openDialog(elements.detailDialog, trigger);
  elements.detailDialog.querySelector("[data-close-detail]")?.focus();
  await loadDetailHistory(Number(customer.id));
}

async function loadDetailHistory(id, { append = false, before = null } = {}) {
  state.detailController?.abort();
  const controller = new AbortController();
  state.detailController = controller;
  const requestId = ++state.detailRequestId;

  if (!append) {
    state.detailHistory = [];
    state.detailNextBefore = null;
  }
  state.detailHistoryLoading = true;
  state.detailHistoryError = null;
  renderDetail(elements, state);

  try {
    const page = await fetchHistory(id, { before, signal: controller.signal });
    if (requestId !== state.detailRequestId || state.detailId !== id) {
      return;
    }
    const events = Array.isArray(page) ? page : (page?.events ?? []);
    state.detailHistory = append ? [...state.detailHistory, ...events] : events;
    state.detailNextBefore = Array.isArray(page) ? null : (page?.nextBefore ?? null);
  } catch (error) {
    if (error?.name === "AbortError" || requestId !== state.detailRequestId) {
      return;
    }
    state.detailHistoryError =
      error instanceof Error ? error.message : "History could not be loaded.";
  } finally {
    if (requestId === state.detailRequestId) {
      state.detailHistoryLoading = false;
      renderDetail(elements, state);
    }
  }
}

function closeDetail() {
  state.detailController?.abort();
  state.detailController = null;
  if (elements.detailDialog?.open) {
    elements.detailDialog.close();
  }
  state.detailId = null;
  state.detailCustomer = null;
  state.detailHistory = [];
  state.detailHistoryLoading = false;
  state.detailHistoryError = null;
  state.detailNextBefore = null;
}

function openEditFromDetail() {
  const customer = state.detailCustomer;
  if (!customer) return;
  const trigger = elements.detailDialog.__trigger;
  elements.detailDialog.close();
  openEditDialog(customer, trigger);
}

function openDeleteFromDetail() {
  const customer = state.detailCustomer;
  if (!customer) return;
  const trigger = elements.detailDialog.__trigger;
  elements.detailDialog.close();
  openDeleteDialog(customer, trigger);
}

async function copyEmail() {
  const email = state.detailCustomer?.email;
  if (!email) {
    return;
  }
  try {
    await navigator.clipboard.writeText(email);
    showToast("Email address copied.");
    announce("Email address copied.");
  } catch {
    showToast(`Email address: ${email}`, "error");
  }
}

async function handleRowAction(action, id, trigger) {
  const customer = state.customers.find((item) => Number(item.id) === id);
  if (!customer) {
    return;
  }

  if (action === "edit") {
    openEditDialog(customer, trigger);
  } else if (action === "delete") {
    openDeleteDialog(customer, trigger);
  } else if (action === "restore") {
    await restoreCustomerById(id, customerName(customer));
  }
}

/* ------------------------------------------------------------------ */
/* Bulk selection                                                      */
/* ------------------------------------------------------------------ */

function refreshSelectionUi() {
  render(elements, state);
}

function setBulkBusy(busy) {
  bulkBusy = busy;
  elements.bulkBar?.classList.toggle("is-busy", busy);
  for (const button of [elements.bulkStatusApply, elements.bulkDelete, elements.bulkRestore, elements.bulkClear]) {
    if (button) button.disabled = busy;
  }
  if (elements.bulkStatus) elements.bulkStatus.disabled = busy;
}

/**
 * @param {{ action: "delete" | "restore" | "status", status?: string }} request
 */
async function runBulk({ action, status } = { action: "delete" }) {
  if (bulkBusy) return;
  const ids = Array.from(state.selectedIds);
  if (ids.length === 0) return;

  setBulkBusy(true);
  try {
    let updated = 0;
    const missing = [];
    const errors = [];

    // The API accepts at most 200 ids per request; selections can span pages.
    for (const chunk of chunkIds(ids)) {
      const result = await bulkCustomers({ action, ids: chunk, status });
      updated += Number(result?.updated) || 0;
      if (Array.isArray(result?.missing)) {
        missing.push(...result.missing);
      }
      if (Array.isArray(result?.errors)) {
        errors.push(...result.errors);
      }
    }

    const summary = bulkOutcomeSummary({ updated, missing, errors });
    showToast(summary.text, summary.hasIssues ? "error" : "success", {
      ...(summary.hasIssues ? { duration: 7_000 } : {}),
    });
    if (errors.length) {
      announce(`Bulk action failed for ${errors.length} customers: ${errors[0].error}`);
    } else {
      announce(`Bulk action complete: ${summary.text}`);
    }

    clearSelection();
    refreshSelectionUi();
    notifyCustomersChanged();
    await loadCustomers({ refreshStats: true });
  } catch (error) {
    showToast(
      error instanceof Error ? error.message : "The bulk action could not be completed.",
      "error",
    );
  } finally {
    setBulkBusy(false);
    refreshSelectionUi();
  }
}

/* ------------------------------------------------------------------ */
/* Import / export                                                     */
/* ------------------------------------------------------------------ */

async function handleExport(format) {
  const extension = format === "json" ? "json" : "csv";
  elements.exportMenu?.removeAttribute("open");

  try {
    const blob = await downloadCustomers({
      format,
      q: state.query,
      status: state.status,
      deleted: state.deleted,
    });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = `customers.${extension}`;
    anchor.rel = "noreferrer";
    document.body.append(anchor);
    anchor.click();
    anchor.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 0);
    showToast(`Exported customers as ${extension.toUpperCase()}.`);
    announce(`Export started as ${extension.toUpperCase()}.`);
  } catch (error) {
    showToast(
      error instanceof Error ? error.message : "The export could not be downloaded.",
      "error",
    );
  }
}

/**
 * Import a previewed payload after the user confirms.
 *
 * @param {{ payload: unknown, format: "json" | "csv" }} request
 */
async function runImport({ payload, format }) {
  try {
    const result = await importCustomers(payload, { format });
    const created = Number(result?.created) || 0;
    const failed = Array.isArray(result?.failed) ? result.failed : [];
    const summary = `Imported ${created} customer${created === 1 ? "" : "s"}${
      failed.length ? `; ${failed.length} failed` : ""
    }.`;

    showToast(summary, failed.length ? "error" : "success", {
      duration: failed.length ? 8_000 : 4_500,
    });
    if (failed.length) {
      announce(`Import finished. ${summary} First error: ${failed[0].error}`);
    } else {
      announce(summary);
    }
    notifyCustomersChanged();
    await loadCustomers({ refreshStats: true });
  } catch (error) {
    showToast(
      error instanceof Error ? error.message : "The file could not be imported.",
      "error",
    );
  }
}

/**
 * Validate a selected file with a dry run, then let the user confirm the import.
 * A file with no valid rows never triggers a write.
 */
async function handleImportFile() {
  const file = elements.importFile.files?.[0];
  if (!file) {
    return;
  }

  setButtonLoading(elements.importButton, true);
  try {
    const text = await file.text();
    const csv = /\.csv$/i.test(file.name) || file.type === "text/csv";
    let payload = text;
    if (!csv) {
      try {
        payload = JSON.parse(text);
      } catch {
        throw new Error("The selected file is not valid JSON or CSV.");
      }
      if (!Array.isArray(payload) || payload.length === 0) {
        throw new Error("The file must contain a non-empty JSON array of customers.");
      }
    }
    const format = csv ? "csv" : "json";

    // Validate first so a bad file never writes a partial batch.
    const preview = await importCustomers(payload, { format, dryRun: true });
    const validRows = Number(preview?.valid) || 0;
    const failed = Array.isArray(preview?.failed) ? preview.failed : [];

    if (validRows === 0) {
      const first = failed[0]?.error ?? "No customer rows were found.";
      throw new Error(`The file has no valid rows. ${first}`);
    }

    if (failed.length) {
      showToast(
        `${validRows} ready, ${failed.length} invalid: ${failed[0].error}`,
        "error",
        {
          actionLabel: `Import ${validRows}`,
          onAction: () => runImport({ payload, format }),
          duration: 10_000,
        },
      );
      announce(`${validRows} rows are ready and ${failed.length} are invalid.`);
    } else {
      showToast(
        `${validRows} customer${validRows === 1 ? "" : "s"} ready to import.`,
        "success",
        {
          actionLabel: "Import",
          onAction: () => runImport({ payload, format }),
          duration: 10_000,
        },
      );
    }
  } catch (error) {
    showToast(
      error instanceof Error ? error.message : "The file could not be imported.",
      "error",
    );
  } finally {
    setButtonLoading(elements.importButton, false);
    elements.importFile.value = "";
  }
}

/* ------------------------------------------------------------------ */
/* Events                                                              */
/* ------------------------------------------------------------------ */

function bindEvents() {
  elements.addButton?.addEventListener("click", (event) =>
    openCreateDialog(event.currentTarget),
  );

  elements.search?.addEventListener("input", () => {
    window.clearTimeout(searchTimer);
    searchTimer = window.setTimeout(() => applySearch(), 260);
  });

  elements.search?.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && elements.search.value) {
      elements.search.value = "";
      state.query = "";
      resetForNewView();
      render(elements, state);
      syncUrl({ push: true });
      loadCustomers();
    }
  });

  elements.statusButtons.forEach((button) => {
    button.addEventListener("click", () => setStatusFilter(button.dataset.status));
  });
  elements.trashButton?.addEventListener("click", () => setTrashMode(!state.deleted));

  elements.sortHeaders.forEach((header) => {
    const button = header.querySelector("[data-sort-button]");
    button?.addEventListener("click", () => applySorting(header.dataset.sort));
  });

  elements.mobileSort?.addEventListener("change", () => {
    state.sort = elements.mobileSort.value;
    resetForNewView();
    render(elements, state);
    syncUrl({ push: true });
    loadCustomers();
  });

  elements.rows?.addEventListener("click", (event) => {
    const target = event.target;
    const actionButton = target.closest?.("button[data-action]");
    if (actionButton) {
      handleRowAction(
        actionButton.dataset.action,
        Number(actionButton.dataset.id),
        actionButton,
      );
      return;
    }

    if (target.closest?.("a, button, input, label, select, textarea")) {
      return;
    }

    const row = target.closest?.("tr[data-customer-id]");
    if (row) {
      const customer = state.customers.find(
        (item) => Number(item.id) === Number(row.dataset.customerId),
      );
      if (customer) {
        openDetail(customer, row);
      }
    }
  });

  elements.rows?.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" && event.key !== " ") {
      return;
    }
    const row = event.target.closest?.("tr[data-customer-id]");
    if (!row || event.target !== row) {
      return;
    }
    event.preventDefault();
    const customer = state.customers.find(
      (item) => Number(item.id) === Number(row.dataset.customerId),
    );
    if (customer) {
      openDetail(customer, row);
    }
  });

  elements.rows?.addEventListener("change", (event) => {
    const checkbox = event.target.closest?.(".row-checkbox");
    if (!checkbox) {
      return;
    }
    state.selectedIds = toggleSelected(
      state.selectedIds,
      Number(checkbox.dataset.id),
      checkbox.checked,
    );
    refreshSelectionUi();
  });

  elements.selectAll?.addEventListener("change", () => {
    state.selectedIds = setSelected(
      state.customers.map((customer) => customer.id),
      elements.selectAll.checked,
    );
    refreshSelectionUi();
  });

  elements.bulkClear?.addEventListener("click", () => {
    clearSelection();
    refreshSelectionUi();
  });

  elements.bulkStatusApply?.addEventListener("click", () =>
    runBulk({ action: "status", status: elements.bulkStatus.value }),
  );
  elements.bulkDelete?.addEventListener("click", () => runBulk({ action: "delete" }));
  elements.bulkRestore?.addEventListener("click", () => runBulk({ action: "restore" }));

  elements.customerForm?.addEventListener("submit", handleFormSubmit);
  elements.customerForm?.addEventListener("input", (event) => {
    hideFormError();
    hideDiscardWarning();
    const field = event.target?.name;
    if (field && Object.hasOwn(FIELD_ERROR_IDS, field)) {
      clearFieldError(field);
    }
  });

  elements.customerDialog?.querySelectorAll("[data-close-dialog]").forEach((button) => {
    button.addEventListener("click", () => attemptCloseCustomerDialog());
  });

  elements.customerDialog?.addEventListener("cancel", (event) => {
    event.preventDefault();
    attemptCloseCustomerDialog();
  });

  elements.customerDialog?.addEventListener("click", (event) => {
    if (event.target === elements.customerDialog) {
      attemptCloseCustomerDialog();
    }
  });

  elements.customerDialog?.addEventListener("close", () => {
    hideDiscardWarning();
    restoreDialogFocus(elements.customerDialog);
  });

  elements.keepEditing?.addEventListener("click", () => {
    hideDiscardWarning();
    elements.firstName?.focus();
  });

  elements.discardChanges?.addEventListener("click", () => {
    hideDiscardWarning();
    formSnapshot = serializeForm();
    elements.customerDialog.close();
  });

  elements.deleteDialog?.querySelectorAll("[data-close-delete]").forEach((button) => {
    button.addEventListener("click", () => elements.deleteDialog.close());
  });

  elements.deleteDialog?.addEventListener("click", (event) => {
    if (event.target === elements.deleteDialog) {
      elements.deleteDialog.close();
    }
  });
  elements.deleteDialog?.addEventListener("close", () =>
    restoreDialogFocus(elements.deleteDialog),
  );

  elements.confirmDelete?.addEventListener("click", handleDelete);
  elements.loadMore?.addEventListener("click", loadMore);

  elements.emptyAction?.addEventListener("click", () => {
    const action = elements.emptyState.dataset.action;
    if (action === "add") {
      openCreateDialog(elements.emptyAction);
    } else if (action === "clear") {
      clearFilters();
    } else if (action === "active") {
      setTrashMode(false);
    } else {
      loadCustomers();
    }
  });

  elements.detailDialog?.querySelectorAll("[data-close-detail]").forEach((button) => {
    button.addEventListener("click", closeDetail);
  });
  elements.detailDialog?.addEventListener("click", (event) => {
    if (event.target === elements.detailDialog) {
      closeDetail();
    }
  });
  elements.detailDialog?.addEventListener("close", () => {
    restoreDialogFocus(elements.detailDialog);
    state.detailController?.abort();
    state.detailController = null;
  });

  elements.detailEdit?.addEventListener("click", openEditFromDetail);
  elements.detailDelete?.addEventListener("click", openDeleteFromDetail);
  elements.detailRestore?.addEventListener("click", async () => {
    const customer = state.detailCustomer;
    if (!customer) return;
    closeDetail();
    await restoreCustomerById(Number(customer.id), customerName(customer));
  });
  elements.detailCopy?.addEventListener("click", copyEmail);

  elements.detailBody?.addEventListener("click", (event) => {
    const retry = event.target.closest?.('[data-action="retry-history"]');
    if (retry && state.detailCustomer) {
      loadDetailHistory(Number(state.detailCustomer.id));
      return;
    }

    const more = event.target.closest?.('[data-action="history-more"]');
    if (more && state.detailCustomer && !state.detailHistoryLoading) {
      loadDetailHistory(Number(state.detailCustomer.id), {
        append: true,
        before: state.detailNextBefore,
      });
    }
  });

  elements.importButton?.addEventListener("click", () => elements.importFile?.click());
  elements.importFile?.addEventListener("change", handleImportFile);
  elements.exportMenu?.querySelectorAll("[data-export]").forEach((button) => {
    button.addEventListener("click", () => handleExport(button.dataset.export));
  });

  elements.retryButton?.addEventListener("click", () =>
    loadCustomers({ refreshStats: true }),
  );

  elements.themeToggle?.addEventListener("click", () => {
    const theme = nextTheme(currentTheme);
    themePreference = theme;
    setTheme(theme, { persist: true });
    announce(`${theme === "dark" ? "Dark" : "Light"} mode enabled.`);
  });

  elements.tokenButton?.addEventListener("click", openTokenDialog);
  elements.tokenForm?.addEventListener("submit", saveTokenFromDialog);
  elements.tokenInput?.addEventListener("input", () => {
    elements.tokenInput.removeAttribute("aria-invalid");
    elements.tokenError.hidden = true;
  });
  elements.tokenClear?.addEventListener("click", clearToken);
  elements.tokenDialog?.querySelectorAll("[data-close-token]").forEach((button) => {
    button.addEventListener("click", () => elements.tokenDialog.close());
  });
  elements.tokenDialog?.addEventListener("close", () =>
    restoreDialogFocus(elements.tokenDialog),
  );
  elements.tokenDialog?.addEventListener("click", (event) => {
    if (event.target === elements.tokenDialog) {
      elements.tokenDialog.close();
    }
  });

  window.addEventListener("online", () => {
    if (elements.offlineBanner && !elements.offlineBanner.hidden) {
      showOffline(true, "Connection restored. Retry to reload the customer list.");
    }
  });
  window.addEventListener("offline", () => {
    showOffline(true, "You’re offline. Changes may not save until the connection is back.");
    setApiStatus(false);
  });
  window.addEventListener("popstate", handlePopState);

  document.addEventListener("keydown", (event) => {
    const tag = document.activeElement?.tagName;
    const typing = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";

    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
      event.preventDefault();
      elements.search?.focus();
      elements.search?.select();
    } else if (
      event.key === "/" &&
      !typing &&
      !elements.customerDialog?.open &&
      !elements.detailDialog?.open
    ) {
      event.preventDefault();
      elements.search?.focus();
    }
  });
}

/* ------------------------------------------------------------------ */
/* Boot                                                                */
/* ------------------------------------------------------------------ */

initTheme();
initCrossTabSync();
bindEvents();

const initialUrlState = readUrlState(window.location.search);
applyUrlState(initialUrlState);
render(elements, state);
syncUrl();
loadCustomers({
  initial: true,
  restoreOffset: initialUrlState.offset,
  restoreCursor: initialUrlState.cursor,
});
