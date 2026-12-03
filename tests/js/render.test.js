// @vitest-environment jsdom
import { beforeEach, describe, expect, test } from "vitest";

import { render } from "../../static/js/render.js";

function buildElements() {
  document.body.innerHTML = `
    <div id="table-wrap"></div>
    <div id="empty-state" hidden>
      <h3 id="empty-title"></h3>
      <p id="empty-copy"></p>
      <button id="empty-action"></button>
    </div>
    <div id="panel-footer" hidden><button id="load-more"></button></div>
    <p id="result-count"></p>
    <button class="status-filter" data-status="all"></button>
    <button class="status-filter" data-status="active"></button>
    <button id="trash-toggle"></button>
    <div id="bulk-bar" hidden><strong id="bulk-count"></strong>
      <div id="bulk-status-group"></div>
      <button id="bulk-delete"></button>
      <button id="bulk-restore" hidden></button>
    </div>
    <input type="checkbox" id="select-all" />
    <table>
      <thead>
        <tr>
          <th data-sort="last_name" aria-sort="none"><button data-label="Customer"></button></th>
          <th data-sort="created_at" aria-sort="none"><button data-label="Added"></button></th>
        </tr>
      </thead>
      <tbody id="customer-rows"></tbody>
    </table>
  `;

  const statValues = document.createElement("div");
  const activeStat = document.createElement("strong");
  activeStat.dataset.stat = "active";
  const totalCount = document.createElement("span");
  totalCount.dataset.count = "total";
  const trashCount = document.createElement("span");
  trashCount.dataset.count = "trash";
  statValues.append(activeStat, totalCount, trashCount);

  const statCards = document.createElement("div");
  statCards.innerHTML = `
    <article data-stat-card="total"><span class="stat-label"></span><span class="stat-note"></span></article>
    <article data-stat-card="active"><span class="stat-label"></span><span class="stat-note"></span></article>
    <article data-stat-card="leads"><span class="stat-label"></span><span class="stat-note"></span></article>
    <article data-stat-card="inactive"><span class="stat-label"></span><span class="stat-note"></span></article>
  `;
  document.body.append(statValues, statCards);

  return {
    rows: document.getElementById("customer-rows"),
    tableWrap: document.getElementById("table-wrap"),
    emptyState: document.getElementById("empty-state"),
    emptyTitle: document.getElementById("empty-title"),
    emptyCopy: document.getElementById("empty-copy"),
    emptyAction: document.getElementById("empty-action"),
    panelFooter: document.getElementById("panel-footer"),
    loadMore: document.getElementById("load-more"),
    resultCount: document.getElementById("result-count"),
    statValues: statValues.querySelectorAll("[data-stat]"),
    countValues: statValues.querySelectorAll("[data-count]"),
    statCards: statCards.querySelectorAll("[data-stat-card]"),
    statusButtons: document.querySelectorAll(".status-filter"),
    trashButton: document.getElementById("trash-toggle"),
    sortHeaders: document.querySelectorAll("th[data-sort]"),
    selectAll: document.getElementById("select-all"),
    bulkBar: document.getElementById("bulk-bar"),
    bulkCount: document.getElementById("bulk-count"),
    bulkStatusGroup: document.getElementById("bulk-status-group"),
    bulkDelete: document.getElementById("bulk-delete"),
    bulkRestore: document.getElementById("bulk-restore"),
  };
}

function baseState(overrides = {}) {
  return {
    customers: [],
    stats: { total: 0, active: 0, leads: 0, inactive: 0 },
    trashCount: null,
    query: "",
    status: "all",
    sort: "-created_at",
    deleted: false,
    total: 0,
    hasMore: false,
    loading: false,
    loadingMore: false,
    error: null,
    selectedIds: new Set(),
    ...overrides,
  };
}

function customer(overrides = {}) {
  return {
    id: 1,
    firstName: "Ada",
    lastName: "Lovelace",
    email: "ada@example.com",
    phone: null,
    company: null,
    status: "lead",
    notes: null,
    createdAt: "2026-10-31T14:32:08.411Z",
    updatedAt: "2026-10-31T14:32:08.411Z",
    version: 1,
    deletedAt: null,
    ...overrides,
  };
}

beforeEach(() => {
  document.body.innerHTML = "";
});

describe("render", () => {
  test("renders untrusted customer text without creating markup", () => {
    const elements = buildElements();
    render(
      elements,
      baseState({
        customers: [
          customer({
            firstName: '<img src=x onerror="alert(1)">',
            lastName: "Lovelace",
          }),
        ],
        total: 1,
      }),
    );

    const rows = document.getElementById("customer-rows");
    expect(rows.textContent).toContain('<img src=x onerror="alert(1)">');
    expect(rows.querySelector("img")).toBeNull();
    expect(document.getElementById("result-count").textContent).toBe("1 customer");
  });

  test("shows the empty state when there are no matches", () => {
    const elements = buildElements();
    render(elements, baseState({ query: "missing", total: 0 }));

    expect(document.getElementById("empty-state").hidden).toBe(false);
    expect(document.getElementById("empty-title").textContent).toBe(
      "No matching customers",
    );
    expect(document.getElementById("result-count").textContent).toBe("0 matches");
  });

  test("renders checkbox labels, deleted flags and restore actions", () => {
    const elements = buildElements();
    render(
      elements,
      baseState({
        customers: [customer({ deletedAt: "2026-11-01T10:00:00.000Z" })],
        deleted: true,
        total: 1,
      }),
    );

    const checkbox = document.querySelector(".row-checkbox");
    expect(checkbox.getAttribute("aria-label")).toBe("Select Ada Lovelace");
    expect(document.querySelector(".trash-flag").textContent).toBe("In trash");
    expect(document.querySelector('button[data-action="restore"]')).not.toBeNull();
    expect(document.querySelector('button[data-action="delete"]')).toBeNull();
    expect(document.getElementById("result-count").textContent).toBe("1 customer in trash");
  });

  test("marks the active sort column and direction", () => {
    const elements = buildElements();
    render(elements, baseState({ sort: "-last_name" }));

    const header = document.querySelector('th[data-sort="last_name"]');
    expect(header.getAttribute("aria-sort")).toBe("descending");
    expect(document.querySelector('th[data-sort="created_at"]').getAttribute("aria-sort")).toBe(
      "none",
    );
  });

  test("renders status and trash counts and swaps card labels in trash mode", () => {
    const elements = buildElements();
    render(
      elements,
      baseState({
        customers: [customer({ deletedAt: "2026-11-01T10:00:00.000Z", status: "inactive" })],
        deleted: true,
        stats: { total: 1, active: 0, leads: 0, inactive: 1 },
        trashCount: 4,
        total: 1,
      }),
    );

    expect(document.querySelector('[data-count="trash"]').textContent).toBe("4");
    expect(document.querySelector('[data-stat-card="total"] .stat-label').textContent).toBe(
      "In trash",
    );
    expect(document.querySelector('[data-stat-card="active"] .stat-label').textContent).toBe(
      "Active in trash",
    );
  });

  test("shows the bulk bar and select-all state from selection", () => {
    const elements = buildElements();
    render(
      elements,
      baseState({
        customers: [customer({ id: 1 }), customer({ id: 2, email: "two@example.com" })],
        total: 2,
        selectedIds: new Set([1]),
      }),
    );

    expect(document.getElementById("bulk-bar").hidden).toBe(false);
    expect(document.getElementById("bulk-count").textContent).toBe("1");
    expect(document.getElementById("select-all").indeterminate).toBe(true);
    expect(document.querySelector('.row-checkbox[data-id="1"]').checked).toBe(true);
  });
});
