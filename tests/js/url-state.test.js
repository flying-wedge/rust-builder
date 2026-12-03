import { describe, expect, test } from "vitest";

import {
  buildSearch,
  buildUrlParams,
  normalizeSort,
  normalizeStatus,
  parseOffset,
  readUrlState,
  sameView,
  sortColumn,
  sortDescending,
  toggleSort,
} from "../../static/js/url-state.js";

describe("readUrlState", () => {
  test("reads a full view state", () => {
    const state = readUrlState(
      "?q=ada&status=active&sort=-last_name&deleted=true&offset=50&cursor=abc",
    );

    expect(state).toEqual({
      q: "ada",
      status: "active",
      sort: "-last_name",
      deleted: true,
      offset: 50,
      cursor: "abc",
    });
  });

  test("falls back to safe defaults for unknown values", () => {
    const state = readUrlState("?status=pending&sort=-nope&offset=-4&deleted=0");

    expect(state.status).toBe("all");
    expect(state.sort).toBe("-created_at");
    expect(state.offset).toBe(0);
    expect(state.deleted).toBe(false);
  });

  test("trims and caps search text", () => {
    const state = readUrlState(`?q=${encodeURIComponent(`  ${"a".repeat(250)}  `)}`);
    expect(state.q).toHaveLength(200);
  });

  test("accepts the leading question mark or a bare query", () => {
    expect(readUrlState("q=ada").q).toBe("ada");
  });
});

describe("buildSearch", () => {
  test("omits defaults for a clean first page", () => {
    expect(buildSearch({ q: "", status: "all", sort: "-created_at", offset: 0 })).toBe("");
  });

  test("serializes filters, sort, trash mode and page position", () => {
    const search = buildSearch({
      q: "ada lovelace",
      status: "lead",
      sort: "last_name",
      deleted: true,
      offset: 50,
      cursor: "cursor-1",
    });

    const params = new URLSearchParams(search);
    expect(params.get("q")).toBe("ada lovelace");
    expect(params.get("status")).toBe("lead");
    expect(params.get("sort")).toBe("last_name");
    expect(params.get("deleted")).toBe("true");
    expect(params.get("offset")).toBe("50");
    expect(params.get("cursor")).toBeNull();
  });

  test("includes a cursor only for the default sort", () => {
    const params = buildUrlParams({ cursor: "abc" });
    expect(params.get("cursor")).toBe("abc");

    const sorted = buildUrlParams({ sort: "last_name", cursor: "abc" });
    expect(sorted.get("cursor")).toBeNull();
  });
});

describe("sort helpers", () => {
  test("normalizes aliases and unknown columns", () => {
    expect(normalizeSort("lastName")).toBe("last_name");
    expect(normalizeSort("-createdAt")).toBe("-created_at");
    expect(normalizeSort("nope")).toBe("-created_at");
  });

  test("toggles direction on the active column", () => {
    expect(toggleSort("-last_name", "last_name")).toBe("last_name");
    expect(toggleSort("last_name", "last_name")).toBe("-last_name");
  });

  test("starts date columns descending and text columns ascending", () => {
    expect(toggleSort("-last_name", "created_at")).toBe("-created_at");
    expect(toggleSort("-created_at", "company")).toBe("company");
  });

  test("reports the column and direction", () => {
    expect(sortColumn("-updated_at")).toBe("updated_at");
    expect(sortDescending("-updated_at")).toBe(true);
    expect(sortDescending("status")).toBe(false);
  });
});

describe("misc helpers", () => {
  test("normalizes status values", () => {
    expect(normalizeStatus(" ACTIVE ")).toBe("active");
    expect(normalizeStatus("bogus")).toBe("all");
  });

  test("parses offsets safely", () => {
    expect(parseOffset("50")).toBe(50);
    expect(parseOffset("-1")).toBe(0);
    expect(parseOffset("nope")).toBe(0);
    expect(parseOffset("9999999")).toBe(1_000_000);
  });

  test("sameView ignores pagination but not filters", () => {
    expect(sameView({ q: "ada", offset: 50 }, { q: "ada", offset: 0 })).toBe(true);
    expect(sameView({ q: "ada" }, { q: "grace" })).toBe(false);
    expect(sameView({ deleted: true }, { deleted: false })).toBe(false);
  });
});
