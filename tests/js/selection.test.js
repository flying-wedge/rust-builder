import { describe, expect, test } from "vitest";

import {
  idSet,
  pruneSelection,
  selectionState,
  setSelected,
  toggleSelected,
} from "../../static/js/selection.js";

describe("selection helpers", () => {
  test("normalizes ids", () => {
    expect(Array.from(idSet(["1", 2, "nope"]))).toEqual([1, 2]);
  });

  test("adds and removes a single id without mutating the original", () => {
    const original = new Set([1]);
    const added = toggleSelected(original, 2, true);
    const removed = toggleSelected(original, 1, false);

    expect(Array.from(added)).toEqual([1, 2]);
    expect(Array.from(removed)).toEqual([]);
    expect(Array.from(original)).toEqual([1]);
  });

  test("selects all visible ids", () => {
    expect(Array.from(setSelected([1, 2, 3], true))).toEqual([1, 2, 3]);
    expect(setSelected([1, 2, 3], false).size).toBe(0);
  });

  test("prunes ids that are no longer visible", () => {
    const pruned = pruneSelection(new Set([1, 2, 3]), [2, 3, 4]);
    expect(Array.from(pruned)).toEqual([2, 3]);
  });

  test("describes all, some and none", () => {
    expect(selectionState([1, 2], new Set([1, 2]))).toEqual({
      count: 2,
      all: true,
      some: false,
    });
    expect(selectionState([1, 2], new Set([1]))).toEqual({
      count: 1,
      all: false,
      some: true,
    });
    expect(selectionState([1, 2], new Set())).toEqual({
      count: 0,
      all: false,
      some: false,
    });
    expect(selectionState([], new Set())).toEqual({
      count: 0,
      all: false,
      some: false,
    });
  });
});
