import { describe, expect, test } from "vitest";

import {
  FIELD_LIMITS,
  MIN_TOKEN_LENGTH,
  isFormDirty,
  isValidEmail,
  validateApiToken,
  validateCustomer,
} from "../../static/js/validation.js";

const valid = {
  firstName: "Ada",
  lastName: "Lovelace",
  email: "ada@example.com",
  phone: "+1 555 0100",
  company: "Analytical Engines",
  status: "active",
  notes: "Prefers email.",
};

describe("isValidEmail", () => {
  test("accepts ordinary addresses", () => {
    expect(isValidEmail("ada@example.com")).toBe(true);
    expect(isValidEmail("ada+notes@example.co.uk")).toBe(true);
  });

  test("rejects missing parts, spaces and bad domains", () => {
    for (const value of [
      "",
      "ada",
      "ada@",
      "@example.com",
      "ada@example",
      "ada @example.com",
      "ada@example..com",
      "ada@-example.com",
    ]) {
      expect(isValidEmail(value), value).toBe(false);
    }
  });
});

describe("validateCustomer", () => {
  test("accepts a complete record", () => {
    expect(validateCustomer(valid)).toEqual({ valid: true, errors: {} });
  });

  test("reports required fields", () => {
    const result = validateCustomer({});
    expect(result.valid).toBe(false);
    expect(result.errors.firstName).toBe("First name is required.");
    expect(result.errors.lastName).toBe("Last name is required.");
    expect(result.errors.email).toBe("Email is required.");
  });

  test("reports an invalid email", () => {
    const result = validateCustomer({ ...valid, email: "not-an-email" });
    expect(result.errors.email).toContain("valid email");
  });

  test("enforces maximum lengths", () => {
    const result = validateCustomer({
      ...valid,
      firstName: "a".repeat(FIELD_LIMITS.firstName + 1),
      phone: "1".repeat(FIELD_LIMITS.phone + 1),
      company: "c".repeat(FIELD_LIMITS.company + 1),
      notes: "n".repeat(FIELD_LIMITS.notes + 1),
    });

    expect(result.errors.firstName).toContain("100 characters");
    expect(result.errors.phone).toContain("40 characters");
    expect(result.errors.company).toContain("160 characters");
    expect(result.errors.notes).toContain("4000 characters");
  });

  test("rejects an unknown status", () => {
    expect(validateCustomer({ ...valid, status: "archived" }).errors.status).toContain(
      "valid status",
    );
  });
});

describe("validateApiToken", () => {
  test("accepts clearing the token", () => {
    expect(validateApiToken("")).toBe("");
    expect(validateApiToken("   ")).toBe("");
  });

  test("requires the same minimum length as the server", () => {
    expect(validateApiToken("short")).toContain(`at least ${MIN_TOKEN_LENGTH}`);
    expect(validateApiToken("a".repeat(MIN_TOKEN_LENGTH))).toBe("");
  });

  test("rejects whitespace inside a bearer token", () => {
    expect(validateApiToken("a-token-with-enough-length and-more")).toContain(
      "must not contain whitespace",
    );
  });
});

describe("isFormDirty", () => {
  test("compares all editable fields", () => {
    expect(isFormDirty(valid, { ...valid })).toBe(false);
    expect(isFormDirty({ ...valid, lastName: "King" }, valid)).toBe(true);
    expect(isFormDirty({ ...valid, notes: "" }, valid)).toBe(true);
  });
});
