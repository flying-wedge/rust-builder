// @vitest-environment jsdom
import { afterEach, describe, expect, test, vi } from "vitest";

import {
  ApiError,
  api,
  buildCustomerParams,
  bulkCustomers,
  createCustomer,
  createIdempotencyKey,
  deleteCustomer,
  downloadCustomers,
  exportCustomersUrl,
  fetchCustomers,
  fetchHistory,
  fetchStats,
  getApiToken,
  importCustomers,
  isTokenPersistent,
  restoreCustomer,
  setApiToken,
  updateCustomer,
} from "../../static/js/api.js";

afterEach(() => {
  vi.unstubAllGlobals();
  globalThis.localStorage?.clear();
  globalThis.sessionStorage?.clear();
});

function jsonResponse(data, status = 200) {
  return {
    status,
    ok: status >= 200 && status < 300,
    async json() {
      return data;
    },
  };
}

describe("api", () => {
  test("maps JSON errors to ApiError with status and code", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        status: 422,
        ok: false,
        async json() {
          return {
            error: "Email is invalid.",
            code: "validation_failed",
            requestId: "req-123",
          };
        },
      })),
    );

    await expect(api("/api/v1/customers")).rejects.toMatchObject({
      name: "ApiError",
      message: "Email is invalid.",
      status: 422,
      code: "validation_failed",
      requestId: "req-123",
    });
  });

  test("returns null for 204 responses", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({ status: 204, ok: true })),
    );

    await expect(deleteCustomer(1)).resolves.toBeNull();
  });

  test("updates with PATCH and an If-Match header", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ id: 1, version: 2 }));
    vi.stubGlobal("fetch", fetchMock);

    await updateCustomer(1, { lastName: "King" }, 2);

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [, init] = fetchMock.mock.calls[0];
    expect(init.method).toBe("PATCH");
    expect(init.headers["If-Match"]).toBe('"2"');
    expect(init.body).toBe(JSON.stringify({ lastName: "King" }));
  });

  test("ApiError is an Error subclass", () => {
    const error = new ApiError("failed", { status: 500, code: "internal_error" });
    expect(error).toBeInstanceOf(Error);
    expect(error.name).toBe("ApiError");
  });
});

describe("customer list query", () => {
  test("builds q, status, sort, trash and offset parameters", () => {
    const params = buildCustomerParams({
      q: "  ada  ",
      status: "active",
      limit: 25,
      offset: 50,
      sort: "-last_name",
      deleted: true,
    });

    expect(params.get("q")).toBe("ada");
    expect(params.get("status")).toBe("active");
    expect(params.get("limit")).toBe("25");
    expect(params.get("offset")).toBe("50");
    expect(params.get("sort")).toBe("-last_name");
    expect(params.get("deleted")).toBe("true");
  });

  test("omits defaults and prefers a cursor over an offset", () => {
    const params = buildCustomerParams({
      status: "all",
      sort: "-created_at",
      offset: 100,
      cursor: "next-page",
    });

    expect(params.get("status")).toBeNull();
    expect(params.get("sort")).toBeNull();
    expect(params.get("offset")).toBeNull();
    expect(params.get("cursor")).toBe("next-page");
  });

  test("fetchCustomers calls the list endpoint", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ customers: [] }));
    vi.stubGlobal("fetch", fetchMock);

    await fetchCustomers({ q: "ada", status: "lead", sort: "last_name", deleted: true });

    const [url] = fetchMock.mock.calls[0];
    expect(url).toContain("/api/v1/customers?");
    expect(url).toContain("q=ada");
    expect(url).toContain("status=lead");
    expect(url).toContain("sort=last_name");
    expect(url).toContain("deleted=true");
  });

  test("fetchStats scopes counts to search and trash", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ total: 1 }));
    vi.stubGlobal("fetch", fetchMock);

    await fetchStats({ q: "ada", deleted: true });

    const [url] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/v1/customers/stats?q=ada&deleted=true");
  });
});

describe("write and read endpoints", () => {
  test("delete and restore use the soft-delete endpoints", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ id: 1 }));
    vi.stubGlobal("fetch", fetchMock);

    await deleteCustomer(1, 3);
    await restoreCustomer(1, 4);

    const [deleteUrl, deleteInit] = fetchMock.mock.calls[0];
    expect(deleteUrl).toBe("/api/v1/customers/1");
    expect(deleteInit.method).toBe("DELETE");
    expect(deleteInit.headers["If-Match"]).toBe('"3"');

    const [restoreUrl, restoreInit] = fetchMock.mock.calls[1];
    expect(restoreUrl).toBe("/api/v1/customers/1/restore");
    expect(restoreInit.method).toBe("POST");
    expect(restoreInit.headers["If-Match"]).toBe('"4"');
  });

  test("fetchHistory requests a page with an optional cursor", async () => {
    const page = { events: [], nextBefore: 4 };
    const fetchMock = vi.fn(async () => jsonResponse(page));
    vi.stubGlobal("fetch", fetchMock);

    const result = await fetchHistory(7, { before: 9, limit: 25 });
    expect(fetchMock.mock.calls[0][0]).toBe(
      "/api/v1/customers/7/history?before=9&limit=25",
    );
    expect(result).toEqual(page);

    await fetchHistory(7);
    expect(fetchMock.mock.calls[1][0]).toBe("/api/v1/customers/7/history");
  });

  test("bulkCustomers sends the action, ids and optional status", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ updated: 2 }));
    vi.stubGlobal("fetch", fetchMock);

    await bulkCustomers({ action: "status", ids: [1, 2], status: "active" });
    await bulkCustomers({ action: "delete", ids: [3] });

    const [firstUrl, firstInit] = fetchMock.mock.calls[0];
    expect(firstUrl).toBe("/api/v1/customers/bulk");
    expect(firstInit.method).toBe("POST");
    expect(JSON.parse(firstInit.body)).toEqual({
      action: "status",
      ids: [1, 2],
      status: "active",
    });

    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({
      action: "delete",
      ids: [3],
    });
  });

  test("importCustomers posts the JSON array", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ created: 1, failed: [] }));
    vi.stubGlobal("fetch", fetchMock);
    const inputs = [{ firstName: "Ada", lastName: "Lovelace", email: "ada@example.com" }];

    await importCustomers(inputs);

    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/v1/customers/import");
    expect(init.method).toBe("POST");
    expect(JSON.parse(init.body)).toEqual(inputs);
  });

  test("importCustomers sends CSV with a dry-run flag", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ created: 0, failed: [], dryRun: true }));
    vi.stubGlobal("fetch", fetchMock);
    const csv = "first_name,last_name,email\nAda,Lovelace,ada@example.com\n";

    await importCustomers(csv, { format: "csv", dryRun: true });

    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/v1/customers/import?dryRun=true");
    expect(init.body).toBe(csv);
    expect(init.headers["Content-Type"]).toBe("text/csv; charset=utf-8");
  });
});

describe("export and idempotency helpers", () => {
  test("exportCustomersUrl mirrors the current scope", () => {
    expect(
      exportCustomersUrl({ format: "json", q: "ada", status: "lead", deleted: true }),
    ).toBe("/api/v1/customers/export?q=ada&status=lead&deleted=true&format=json");

    expect(exportCustomersUrl({ format: "xml" })).toBe(
      "/api/v1/customers/export?format=csv",
    );
  });

  test("creates a UUID idempotency key when available", () => {
    vi.stubGlobal("crypto", { randomUUID: () => "key-123" });
    expect(createIdempotencyKey()).toBe("key-123");
  });

  test("falls back to random bytes without crypto.randomUUID", () => {
    vi.stubGlobal("crypto", {
      getRandomValues(array) {
        array.fill(10);
        return array;
      },
    });

    expect(createIdempotencyKey()).toBe("0a".repeat(16));
  });

  test("createCustomer sends an idempotency key and can opt out", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ id: 1 }, 201));
    vi.stubGlobal("fetch", fetchMock);
    vi.stubGlobal("crypto", { randomUUID: () => "key-456" });

    await createCustomer({ firstName: "Ada" });
    await createCustomer({ firstName: "Ada" }, { idempotencyKey: null });

    expect(fetchMock.mock.calls[0][1].headers["Idempotency-Key"]).toBe("key-456");
    expect(fetchMock.mock.calls[1][1].headers["Idempotency-Key"]).toBeUndefined();
  });

  test("downloadCustomers sends the bearer token and returns a blob", async () => {
    const blob = new Blob(["id,email\n1,ada@example.com\n"], { type: "text/csv" });
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      async blob() {
        return blob;
      },
    }));
    vi.stubGlobal("fetch", fetchMock);

    setApiToken("a-token-with-enough-length");
    const result = await downloadCustomers({
      format: "csv",
      q: "ada",
      status: "active",
      deleted: true,
    });

    expect(result).toBe(blob);
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe(
      "/api/v1/customers/export?q=ada&status=active&deleted=true&format=csv",
    );
    expect(init.headers.Authorization).toBe("Bearer a-token-with-enough-length");
    expect(init.headers.Accept).toBe("text/csv, application/json");
  });

  test("downloadCustomers maps JSON errors from the export endpoint", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({
        ok: false,
        status: 401,
        async json() {
          return { error: "A valid bearer token is required.", code: "unauthorized" };
        },
      })),
    );

    await expect(downloadCustomers()).rejects.toMatchObject({
      name: "ApiError",
      status: 401,
      code: "unauthorized",
    });
  });

  test("stores an optional bearer token and sends it on requests", async () => {
    const fetchMock = vi.fn(async () => jsonResponse({ customers: [] }));
    vi.stubGlobal("fetch", fetchMock);

    setApiToken("  a-token-with-enough-length  ");
    expect(getApiToken()).toBe("a-token-with-enough-length");
    await fetchCustomers();

    expect(fetchMock.mock.calls[0][1].headers.Authorization).toBe(
      "Bearer a-token-with-enough-length",
    );

    setApiToken("");
    expect(getApiToken()).toBe("");
  });
});

describe("token storage", () => {
  test("persists in localStorage by default", () => {
    setApiToken("token-value");
    expect(getApiToken()).toBe("token-value");
    expect(isTokenPersistent()).toBe(true);
  });

  test("session-only tokens survive until the tab closes", () => {
    setApiToken("session-token", { persist: false });
    expect(getApiToken()).toBe("session-token");
    expect(isTokenPersistent()).toBe(false);
    expect(globalThis.localStorage.getItem("customerHubToken")).toBeNull();
  });

  test("clearing removes both storage locations", () => {
    setApiToken("token-value");
    setApiToken("session-token", { persist: false });
    setApiToken("");
    expect(getApiToken()).toBe("");
    expect(isTokenPersistent()).toBe(false);
  });
});
