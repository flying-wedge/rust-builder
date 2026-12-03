import {
  customerName,
  formatDate,
  formatNumber,
  initialsFor,
  statusLabel,
  statusLabels,
} from "./format.js";
import { icon } from "./icons.js";
import { selectionState } from "./selection.js";
import { sortColumn, sortDescending } from "./url-state.js";

const statCopy = {
  total: { label: "Total records", note: "Everyone in your directory" },
  active: { label: "Active", note: "Current customers" },
  leads: { label: "Leads", note: "Opportunities in progress" },
  inactive: { label: "Inactive", note: "Archived relationships" },
};

const trashStatCopy = {
  total: { label: "In trash", note: "Recoverable records" },
  active: { label: "Active in trash", note: "Restore to use again" },
  leads: { label: "Leads in trash", note: "Restore to follow up" },
  inactive: { label: "Inactive in trash", note: "Restore or leave parked" },
};

/**
 * @param {Record<string, any>} elements
 * @param {Record<string, any>} state
 */
export function render(elements, state) {
  renderStats(elements, state);
  renderStatusFilters(elements, state);
  renderSortHeaders(elements, state);
  renderTable(elements, state);
  renderResultCount(elements, state);
  renderPagination(elements, state);
  renderSelection(elements, state);
}

function renderStats(elements, state) {
  const stats = state.stats ?? {};

  elements.statValues?.forEach((element) => {
    const key = element.dataset.stat;
    element.textContent = formatNumber(stats[key]);
  });

  elements.countValues?.forEach((element) => {
    const key = element.dataset.count;
    if (key === "trash") {
      element.textContent =
        state.trashCount === null || state.trashCount === undefined
          ? "—"
          : formatNumber(state.trashCount);
      return;
    }
    element.textContent = formatNumber(stats[key]);
  });

  const copy = state.deleted ? trashStatCopy : statCopy;
  elements.statCards?.forEach((card) => {
    const key = card.dataset.statCard;
    const labels = copy[key];
    if (!labels) {
      return;
    }
    const label = card.querySelector(".stat-label");
    const note = card.querySelector(".stat-note");
    if (label) label.textContent = labels.label;
    if (note) note.textContent = labels.note;
  });
}

function renderStatusFilters(elements, state) {
  elements.statusButtons?.forEach((button) => {
    const active = button.dataset.status === state.status;
    button.classList.toggle("is-active", active);
    button.setAttribute("aria-pressed", active ? "true" : "false");
  });

  if (elements.trashButton) {
    elements.trashButton.classList.toggle("is-active", Boolean(state.deleted));
    elements.trashButton.setAttribute("aria-pressed", state.deleted ? "true" : "false");
  }
}

function renderSortHeaders(elements, state) {
  if (elements.mobileSort) {
    elements.mobileSort.value = state.sort;
  }

  elements.sortHeaders?.forEach((header) => {
    const column = header.dataset.sort;
    const active = sortColumn(state.sort) === column;
    const direction = active ? (sortDescending(state.sort) ? "descending" : "ascending") : "none";
    header.setAttribute("aria-sort", direction);
    header.dataset.direction = direction;
    const button = header.querySelector("button");
    if (button) {
      button.title = active
        ? `Sort by ${button.dataset.label ?? column} ${direction === "ascending" ? "descending" : "ascending"}`
        : `Sort by ${button.dataset.label ?? column}`;
    }
  });
}

function renderResultCount(elements, state) {
  if (!elements.resultCount) {
    return;
  }

  if (state.loading) {
    elements.resultCount.textContent = state.deleted
      ? "Loading trash…"
      : "Loading customers…";
    return;
  }

  if (state.error) {
    elements.resultCount.textContent = state.deleted
      ? "Could not load trash"
      : "Could not load customers";
    return;
  }

  const loaded = (state.customers ?? []).length;
  const total = Number(state.total) || 0;
  const filtering = Boolean(state.query) || state.status !== "all";
  const noun = filtering ? "match" : "customer";
  const plural = filtering ? "matches" : "customers";
  const suffix = state.deleted ? " in trash" : "";
  const label = `${plural}${suffix}`;

  if (state.hasMore) {
    elements.resultCount.textContent = `${loaded} of ${total} ${label}`;
  } else {
    elements.resultCount.textContent = `${total} ${total === 1 ? noun : plural}${suffix}`;
  }
}

function renderPagination(elements, state) {
  if (!elements.panelFooter || !elements.loadMore) {
    return;
  }
  elements.panelFooter.hidden =
    !state.hasMore || state.loading || state.loadingMore || Boolean(state.error);
  elements.loadMore.disabled = state.loadingMore;
  elements.loadMore.textContent = state.loadingMore ? "Loading…" : "Load more";
}

function renderSelection(elements, state) {
  const customers = state.customers ?? [];
  const selection = state.selectedIds ?? new Set();
  const visibleIds = customers.map((customer) => Number(customer.id));
  const summary = selectionState(visibleIds, selection);

  if (elements.selectAll) {
    elements.selectAll.checked = summary.all;
    elements.selectAll.indeterminate = summary.some;
    elements.selectAll.disabled = visibleIds.length === 0 || state.loading;
  }

  const selectedCount = selection.size;
  if (elements.bulkBar) {
    elements.bulkBar.hidden = selectedCount === 0;
  }
  if (elements.bulkCount) {
    elements.bulkCount.textContent = String(selectedCount);
  }

  if (elements.bulkStatusGroup) {
    elements.bulkStatusGroup.hidden = Boolean(state.deleted);
  }
  if (elements.bulkDelete) {
    elements.bulkDelete.hidden = Boolean(state.deleted);
  }
  if (elements.bulkRestore) {
    elements.bulkRestore.hidden = !state.deleted;
  }
}

function renderTable(elements, state) {
  if (!elements.rows) {
    return;
  }

  if (state.loading) {
    if (elements.tableWrap) elements.tableWrap.hidden = false;
    if (elements.emptyState) elements.emptyState.hidden = true;
    elements.emptyState?.classList.remove("is-error");
    elements.rows.replaceChildren(...Array.from({ length: 4 }, skeletonRow));
    return;
  }

  if (state.error) {
    showEmptyState(elements, {
      title: state.deleted ? "Couldn’t load the trash" : "Couldn’t load customers",
      copy: state.error,
      actionLabel: "Try again",
      action: "retry",
      isError: true,
    });
    elements.rows.replaceChildren();
    return;
  }

  const customers = state.customers ?? [];
  if (customers.length === 0) {
    const filtering = Boolean(state.query) || state.status !== "all";
    let empty;

    if (state.deleted) {
      empty = filtering
        ? {
            title: "No matching customers in the trash",
            copy: "Try a different search or status filter, or clear the filters.",
            actionLabel: "Clear filters",
            action: "clear",
          }
        : {
            title: "Trash is empty",
            copy: "Customers you move to trash stay here until you restore them.",
            actionLabel: "Back to customers",
            action: "active",
          };
    } else {
      empty = filtering
        ? {
            title: "No matching customers",
            copy: "Try a different search or status filter, or clear the filters to see everyone.",
            actionLabel: "Clear filters",
            action: "clear",
          }
        : {
            title: "No customers yet",
            copy: "Add your first customer to start building your directory.",
            actionLabel: "Add customer",
            action: "add",
          };
    }

    showEmptyState(elements, empty);
    elements.rows.replaceChildren();
    return;
  }

  if (elements.tableWrap) elements.tableWrap.hidden = false;
  if (elements.emptyState) elements.emptyState.hidden = true;
  elements.emptyState?.classList.remove("is-error");
  elements.rows.replaceChildren(
    ...customers.map((customer) => renderCustomerRow(customer, state)),
  );
}

function showEmptyState(elements, { title, copy, actionLabel, action, isError = false }) {
  if (!elements.emptyState) {
    return;
  }
  if (elements.tableWrap) elements.tableWrap.hidden = true;
  elements.emptyState.hidden = false;
  elements.emptyState.classList.toggle("is-error", isError);
  if (elements.emptyTitle) elements.emptyTitle.textContent = title;
  if (elements.emptyCopy) elements.emptyCopy.textContent = copy;
  if (elements.emptyAction) elements.emptyAction.textContent = actionLabel;
  elements.emptyState.dataset.action = action;
}

function renderCustomerRow(customer, state) {
  const row = document.createElement("tr");
  const id = Number(customer.id);
  const name = customerName(customer);
  const status = Object.hasOwn(statusLabels, customer.status) ? customer.status : "inactive";
  const selected = (state.selectedIds ?? new Set()).has(id);

  row.className = "customer-row is-clickable";
  row.dataset.customerId = String(id);
  row.tabIndex = 0;
  row.classList.toggle("is-selected", selected);
  row.classList.toggle("is-deleted", Boolean(customer.deletedAt));

  row.append(
    selectCell(id, name, selected),
    personCell(customer, id, name),
    contactCell(customer),
    companyCell(customer.company),
    statusCell(status),
    dateCell(customer.createdAt),
    dateCell(customer.updatedAt),
    actionsCell(customer, id, name),
  );

  return row;
}

function selectCell(id, name, selected) {
  const cell = document.createElement("td");
  cell.className = "select-cell";
  const input = document.createElement("input");
  input.type = "checkbox";
  input.className = "checkbox row-checkbox";
  input.dataset.id = String(id);
  input.checked = selected;
  input.setAttribute("aria-label", `Select ${name}`);
  cell.append(input);
  return cell;
}

function personCell(customer, id, name) {
  const cell = document.createElement("td");
  const wrapper = element("div", "person");
  const avatar = element("span", "avatar", initialsFor(customer));
  avatar.dataset.tone = String(Math.abs(id) % 6);
  avatar.setAttribute("aria-hidden", "true");

  const copy = element("span", "person-copy");
  const meta = element("span", "person-meta");
  meta.append(element("span", "person-id", `#${id}`));
  if (customer.deletedAt) {
    meta.append(element("span", "trash-flag", "In trash"));
  }

  copy.append(element("span", "person-name", name), meta);
  wrapper.append(avatar, copy);
  cell.append(wrapper);
  return cell;
}

function contactCell(customer) {
  const cell = document.createElement("td");
  const wrapper = element("div", "contact");
  const link = document.createElement("a");
  link.href = `mailto:${customer.email ?? ""}`;
  link.title = customer.email ?? "";
  link.textContent = customer.email ?? "";
  wrapper.append(link);

  if (customer.phone) {
    wrapper.append(element("span", "", customer.phone));
  } else {
    wrapper.append(element("span", "muted-dash", "No phone"));
  }

  cell.append(wrapper);
  return cell;
}

function companyCell(company) {
  const cell = document.createElement("td");
  cell.append(
    company ? element("span", "company", company) : element("span", "muted-dash", "—"),
  );
  return cell;
}

function statusCell(status) {
  const cell = document.createElement("td");
  const badge = element("span", "badge");
  badge.dataset.status = status;
  const dot = document.createElement("i");
  dot.setAttribute("aria-hidden", "true");
  badge.append(dot, document.createTextNode(statusLabel(status)));
  cell.append(badge);
  return cell;
}

function dateCell(value) {
  const cell = document.createElement("td");
  cell.append(element("span", "date", formatDate(value)));
  return cell;
}

function actionsCell(customer, id, name) {
  const cell = document.createElement("td");
  const actions = element("div", "row-actions");

  if (customer.deletedAt) {
    actions.append(actionButton("restore", id, `Restore ${name}`, "restore"));
  } else {
    actions.append(
      actionButton("edit", id, `Edit ${name}`, "edit"),
      actionButton("delete", id, `Move ${name} to trash`, "trash"),
    );
  }

  cell.append(actions);
  return cell;
}

function actionButton(action, id, label, iconName) {
  const button = document.createElement("button");
  button.className = "row-action";
  button.type = "button";
  button.dataset.action = action;
  button.dataset.id = String(id);
  button.title = label;
  button.setAttribute("aria-label", label);
  button.append(icon(iconName));
  return button;
}

function skeletonRow() {
  const row = element("tr", "skeleton-row");

  for (let index = 0; index < 8; index += 1) {
    const cell = document.createElement("td");
    if (index === 0) {
      cell.className = "select-cell";
      cell.append(element("span", "skeleton skeleton-check"));
    } else if (index === 1) {
      const personWrapper = element("div", "skeleton-person");
      const stack = element("span", "skeleton-stack");
      stack.append(
        element("span", "skeleton skeleton-short"),
        element("span", "skeleton skeleton-tiny"),
      );
      personWrapper.append(element("span", "skeleton skeleton-avatar"), stack);
      cell.append(personWrapper);
    } else if (index === 4) {
      cell.append(element("span", "skeleton skeleton-pill"));
    } else {
      cell.append(
        element(
          "span",
          index === 2 ? "skeleton skeleton-medium" : "skeleton skeleton-short",
        ),
      );
    }
    row.append(cell);
  }

  return row;
}

export function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) {
    node.className = className;
  }
  if (text !== undefined) {
    node.textContent = text;
  }
  return node;
}
