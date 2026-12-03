import { describe, expect, test } from "vitest";

import { BULK_CHUNK_SIZE, bulkOutcomeSummary, chunkIds } from "../../static/js/bulk.js";

describe("bulk chunking", () => {
  test("normalizes ids and keeps small selections in one chunk", () => {
    expect(chunkIds(["1", 2, Number.NaN, 3])).toEqual([[1, 2, 3]]);
    expect(chunkIds([])).toEqual([]);
  });

  test("splits large selections at the server limit", () => {
    const ids = Array.from({ length: BULK_CHUNK_SIZE * 2 + 1 }, (_, index) => index + 1);
    const chunks = chunkIds(ids);

    expect(chunks).toHaveLength(3);
    expect(chunks[0]).toHaveLength(BULK_CHUNK_SIZE);
    expect(chunks[1]).toHaveLength(BULK_CHUNK_SIZE);
    expect(chunks[2]).toEqual([401]);
  });

  test("supports a custom chunk size and falls back for invalid sizes", () => {
    expect(chunkIds([1, 2, 3, 4, 5], 2)).toEqual([[1, 2], [3, 4], [5]]);
    expect(chunkIds([1, 2, 3], 0)).toEqual([[1, 2, 3]]);
    expect(chunkIds([1, 2, 3], 1.5)).toEqual([[1, 2, 3]]);
  });
});

describe("bulk summaries", () => {
  test("reports a clean update", () => {
    expect(bulkOutcomeSummary({ updated: 3 })).toMatchObject({
      text: "3 updated.",
      hasIssues: false,
      updated: 3,
    });
  });

  test("reports missing and failed records", () => {
    const summary = bulkOutcomeSummary({
      updated: 1,
      missing: [9],
      errors: [{ id: 4, error: "conflict" }],
    });

    expect(summary).toMatchObject({
      text: "1 updated, 1 missing, 1 failed.",
      hasIssues: true,
      missing: 1,
      failed: 1,
    });
  });

  test("handles an empty result defensively", () => {
    expect(bulkOutcomeSummary()).toEqual({
      updated: 0,
      missing: 0,
      failed: 0,
      hasIssues: false,
      text: "0 updated.",
    });
  });
});
