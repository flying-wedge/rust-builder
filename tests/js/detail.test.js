// @vitest-environment jsdom
import { beforeEach, describe, expect, test } from "vitest";

import { changedFields, renderDetail } from "../../static/js/detail.js";

function buildElements() {
  document.body.innerHTML = `
    <p id="detail-kicker"></p>
    <div id="detail-body"></div>
    <button id="detail-edit"></button>
    <button id="detail-delete"></button>
    <button id="detail-restore" hidden></button>
    <button id="detail-copy"></button>
  `;

  return {
    detailKicker: document.getElementById("detail-kicker"),
    detailBody: document.getElementById("detail-body"),
    detailEdit: document.getElementById("detail-edit"),
    detailDelete: document.getElementById("detail-delete"),
    detailRestore: document.getElementById("detail-restore"),
    detailCopy: document.getElementById("detail-copy"),
  };
}

function baseState(overrides = {}) {
  return {
    detailCustomer: {
      id: 7,
      firstName: "Ada",
      lastName: "Lovelace",
      email: "ada@example.com",
      phone: "+1 (555) 010-0100",
      company: "Analytical Engines",
      status: "active",
      notes: "Prefers email.",
      createdAt: "2026-10-31T14:32:08.411Z",
      updatedAt: "2026-11-01T10:00:00.000Z",
      version: 3,
      deletedAt: null,
    },
    detailHistory: [],
    detailHistoryLoading: false,
    detailHistoryError: null,
    ...overrides,
  };
}

beforeEach(() => {
  document.body.innerHTML = "";
});

describe("changedFields", () => {
  test("returns nothing without both snapshots", () => {
    expect(changedFields(null, {})).toEqual([]);
    expect(changedFields({}, null)).toEqual([]);
  });

  test("reports only fields that differ", () => {
    expect(
      changedFields(
        { firstName: "Ada", status: "lead", notes: null },
        { firstName: "Ada", status: "active", notes: null },
      ),
    ).toEqual(["Status: lead → active"]);
  });

  test("truncates very long values", () => {
    const [change] = changedFields({ notes: "a".repeat(100) }, { notes: "b".repeat(100) });
    expect(change).toContain("…");
  });
});

describe("renderDetail", () => {
  test("renders contact links, fields and history counts", () => {
    const elements = buildElements();
    renderDetail(
      elements,
      baseState({
        detailHistory: [
          {
            id: 1,
            action: "create",
            before: null,
            after: {},
            requestId: "req-1",
            createdAt: "2026-11-01T10:00:00.000Z",
          },
        ],
      }),
    );

    const body = elements.detailBody;
    expect(body.textContent).toContain("Ada Lovelace");
    expect(body.textContent).toContain("Analytical Engines");
    expect(body.textContent).toContain("1 event");
    expect(body.querySelector('a[href="mailto:ada@example.com"]')).not.toBeNull();
    expect(body.querySelector('a[href="tel:+15550100100"]')).not.toBeNull();
    expect(elements.detailKicker.textContent).toBe("Customer #7");
    expect(elements.detailEdit.hidden).toBe(false);
    expect(elements.detailDelete.hidden).toBe(false);
    expect(elements.detailRestore.hidden).toBe(true);
  });

  test("shows restore controls and trash metadata for deleted records", () => {
    const elements = buildElements();
    renderDetail(
      elements,
      baseState({
        detailCustomer: {
          ...baseState().detailCustomer,
          deletedAt: "2026-11-02T09:00:00.000Z",
        },
      }),
    );

    expect(elements.detailBody.textContent).toContain("In trash");
    expect(elements.detailBody.textContent).toContain("Restore it");
    expect(elements.detailEdit.hidden).toBe(true);
    expect(elements.detailDelete.hidden).toBe(true);
    expect(elements.detailRestore.hidden).toBe(false);
  });

  test("renders a retry button when history fails", () => {
    const elements = buildElements();
    renderDetail(
      elements,
      baseState({ detailHistoryError: "History is unavailable." }),
    );

    expect(elements.detailBody.textContent).toContain("History is unavailable.");
    expect(
      elements.detailBody.querySelector('[data-action="retry-history"]'),
    ).not.toBeNull();
  });

  test("does nothing without a selected customer", () => {
    const elements = buildElements();
    renderDetail(elements, baseState({ detailCustomer: null }));
    expect(elements.detailBody.childElementCount).toBe(0);
  });
});
