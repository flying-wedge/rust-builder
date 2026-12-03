// @vitest-environment jsdom
import { beforeEach, expect, test, vi } from "vitest";

beforeEach(() => {
  document.body.innerHTML = `
    <div id="customer-panel">
      <div id="table-wrap"><table><tbody id="customer-rows"></tbody></table></div>
      <p id="result-count">Loading customers…</p>
      <div id="empty-state" hidden></div>
      <div id="panel-footer" hidden><button id="load-more">Load more</button></div>
    </div>
    <div id="toast-region"></div>
    <div id="live-region"></div>
  `;
  window.history.replaceState({}, "", "/");

  const list = {
    customers: [
      {
        id: 1,
        firstName: "Ada",
        lastName: "Lovelace",
        email: "ada@example.com",
        phone: null,
        company: "Analytical Engines",
        status: "active",
        notes: null,
        createdAt: "2026-01-01T00:00:00Z",
        updatedAt: "2026-01-01T00:00:00Z",
        version: 1,
        deletedAt: null,
      },
    ],
    total: 1,
    limit: 50,
    offset: 0,
    hasMore: false,
    nextCursor: null,
    statusCounts: { total: 1, active: 1, leads: 0, inactive: 0 },
  };
  const stats = { total: 1, active: 1, leads: 0, inactive: 0 };

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input) => {
      const url = String(input);
      const body = url.includes("deleted=true") || url.includes("/stats") ? stats : list;
      return {
        ok: true,
        status: 200,
        async json() {
          return body;
        },
      };
    }),
  );
  vi.stubGlobal("matchMedia", () => ({
    matches: false,
    addEventListener() {},
    removeEventListener() {},
  }));
  window.localStorage.clear();
});

test("boots the application and renders the first page", async () => {
  await import("../../static/app.js");

  await vi.waitFor(() => {
    expect(document.getElementById("customer-rows")?.textContent).toContain("Ada Lovelace");
  });
  expect(document.getElementById("result-count")?.textContent).toContain("1 customer");
});
