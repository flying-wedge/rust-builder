import { beforeEach, describe, expect, test } from "vitest";

import {
  PAGE_SIZE,
  clearSelection,
  resetPagination,
  resetView,
  state,
} from "../../static/js/store.js";

beforeEach(() => {
  state.offset = 10;
  state.total = 25;
  state.hasMore = true;
  state.nextCursor = "cursor-1";
  state.selectedIds = new Set([1, 2]);
});

describe("store", () => {
  test("uses a 50 record page size by default", () => {
    expect(PAGE_SIZE).toBe(50);
    expect(state.limit).toBe(PAGE_SIZE);
  });

  test("defaults to the newest-first active view", () => {
    expect(state.sort).toBe("-created_at");
    expect(state.deleted).toBe(false);
    expect(state.status).toBe("all");
  });

  test("resetPagination clears offset, totals and the cursor", () => {
    resetPagination();

    expect(state.offset).toBe(0);
    expect(state.total).toBe(0);
    expect(state.hasMore).toBe(false);
    expect(state.nextCursor).toBeNull();
  });

  test("clearSelection empties the selected id set", () => {
    clearSelection();
    expect(state.selectedIds.size).toBe(0);
  });

  test("resetView resets pagination and selection together", () => {
    resetView();

    expect(state.offset).toBe(0);
    expect(state.hasMore).toBe(false);
    expect(state.selectedIds.size).toBe(0);
  });
});
