import { describe, expect, test } from "vitest";

import { formatDate, formatNumber, initialsFor, statusLabel } from "../../static/js/format.js";

describe("initialsFor", () => {
  test("uses the first letter of the first and last names", () => {
    expect(initialsFor({ firstName: "Ada", lastName: "Lovelace" })).toBe("AL");
  });

  test("falls back to a question mark for missing names", () => {
    expect(initialsFor({})).toBe("?");
  });
});

describe("formatDate", () => {
  test("formats a valid timestamp", () => {
    expect(formatDate("2026-10-31T14:32:08.411Z")).not.toBe("—");
  });

  test("marks invalid timestamps", () => {
    expect(formatDate("not-a-date")).toBe("—");
  });
});

describe("formatNumber", () => {
  test("formats numeric values and treats missing values as zero", () => {
    expect(formatNumber(1200)).toBe("1,200");
    expect(formatNumber(undefined)).toBe("0");
  });
});

describe("statusLabel", () => {
  test("returns labels for known statuses", () => {
    expect(statusLabel("lead")).toBe("Lead");
    expect(statusLabel("active")).toBe("Active");
  });

  test("falls back for unknown statuses", () => {
    expect(statusLabel("archived")).toBe("Inactive");
  });
});
