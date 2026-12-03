import { readFile } from "node:fs/promises";

import AxeBuilder from "@axe-core/playwright";
import {
  expect,
  test,
  type APIRequestContext,
  type Page,
} from "@playwright/test";

function trackBrowserErrors(page: Page, ignore: RegExp[] = []): string[] {
  const issues: string[] = [];
  const record = (message: string) => {
    if (/net::ERR_ABORTED|NS_BINDING_ABORTED/.test(message)) {
      return;
    }
    if (!ignore.some((pattern) => pattern.test(message))) {
      issues.push(message);
    }
  };

  page.on("console", (message) => {
    if (message.type() === "error") {
      record(message.text());
    }
  });
  page.on("pageerror", (error) => record(error.message));
  page.on("requestfailed", (request) => {
    record(
      `${request.method()} ${request.url()} failed: ${request.failure()?.errorText ?? "unknown error"}`,
    );
  });

  return issues;
}

async function clearCustomers(request: APIRequestContext) {
  for (let page = 0; page < 10; page += 1) {
    const response = await request.get("/api/v1/customers?limit=200");
    expect(response.ok()).toBeTruthy();
    const { customers } = (await response.json()) as {
      customers: Array<{ id: number }>;
    };

    if (customers.length === 0) {
      return;
    }

    for (const customer of customers) {
      const deleted = await request.delete(`/api/v1/customers/${customer.id}`);
      expect(deleted.ok()).toBeTruthy();
    }

    if (customers.length < 200) {
      return;
    }
  }
}

function unique(prefix: string) {
  return `${prefix}-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
}

async function createCustomer(
  request: APIRequestContext,
  overrides: Record<string, unknown> = {},
) {
  const run = unique("customer");
  const response = await request.post("/api/v1/customers", {
    data: {
      firstName: "Ada",
      lastName: run,
      email: `${run}@example.com`,
      phone: "+1 555 0100",
      company: "Analytical Engines Ltd",
      status: "lead",
      ...overrides,
    },
  });
  expect(response.status()).toBe(201);
  return (await response.json()) as {
    id: number;
    firstName: string;
    lastName: string;
    email: string;
  };
}

async function waitForApp(page: Page, url = "/") {
  await page.goto(url);
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  await expect(page.locator("#result-count")).not.toContainText("Loading");
}

async function openCreateDialog(page: Page) {
  await page.locator("#add-customer").click();
  await expect(page.locator("#customer-dialog")).toBeVisible();
}

async function searchFor(page: Page, query: string) {
  await page.locator("#search-input").fill(query);
  await expect
    .poll(() => new URL(page.url()).searchParams.get("q"))
    .toBe(query);
  await expect(page.locator("#result-count")).not.toContainText("Loading");
}

async function setSort(page: Page, value: string) {
  const mobileSort = page.locator("#mobile-sort");
  if (await mobileSort.isVisible()) {
    await mobileSort.selectOption(value);
    await expect(mobileSort).toHaveValue(value);
    return;
  }

  const column = value.replace(/^-/, "");
  const direction = value.startsWith("-") ? "descending" : "ascending";
  const header = page.locator(`th[data-sort="${column}"]`);
  if ((await header.getAttribute("aria-sort")) !== direction) {
    await header.locator("button").click();
  }
  await expect(header).toHaveAttribute("aria-sort", direction);
}

test.beforeEach(async ({ request }) => {
  await clearCustomers(request);
});

test("creates, edits, searches, filters, and moves a customer to trash", async ({
  page,
}) => {
  const issues = trackBrowserErrors(page);
  const email = `e2e-${Date.now()}@example.com`;

  await waitForApp(page);
  await openCreateDialog(page);

  await page.locator("#first-name").fill("Ada");
  await page.locator("#last-name").fill("Lovelace");
  await page.locator("#email").fill(email);
  await page.locator("#phone").fill("+1 555 0100");
  await page.locator("#company").fill("Analytical Engines Ltd");
  await page.locator("#status").selectOption("active");
  await page.locator("#notes").fill("Prefers email.");
  await page.locator("#save-button").click();

  await expect(page.locator("#toast-region")).toContainText("Customer added.");
  await expect(page.locator("#customer-rows")).toContainText("Ada Lovelace");
  await expect(page.locator("#customer-rows")).toContainText(email);
  await expect(page.locator("#customer-rows")).toContainText("Analytical Engines Ltd");

  let row = page.locator("#customer-rows tr").filter({ hasText: email });
  await row.locator('button[data-action="edit"]').click();
  await expect(page.locator("#customer-dialog")).toBeVisible();
  await page.locator("#last-name").fill("King");
  await page.locator("#status").selectOption("inactive");
  await page.locator("#save-button").click();

  await expect(page.locator("#toast-region")).toContainText("Customer updated.");
  row = page.locator("#customer-rows tr").filter({ hasText: email });
  await expect(row).toContainText("Ada King");
  await expect(row).toContainText("Inactive");

  await page.locator("#search-input").fill("King");
  await expect(page.locator("#result-count")).toContainText("1 match");
  await expect(page.locator("#customer-rows tr")).toHaveCount(1);

  await page.locator("#search-input").fill("");
  await page.locator('.status-filter[data-status="inactive"]').click();
  await expect(page.locator("#result-count")).toContainText("1 match");
  await expect(page.locator("#customer-rows tr")).toHaveCount(1);

  row = page.locator("#customer-rows tr").filter({ hasText: email });
  await row.locator('button[data-action="delete"]').click();
  await expect(page.locator("#delete-dialog")).toBeVisible();
  await expect(page.locator("#delete-dialog")).toContainText("moved to the trash");
  await expect(page.locator("#delete-dialog")).not.toContainText("permanently");
  await page.locator("#confirm-delete").click();

  await expect(page.locator("#toast-region")).toContainText("Moved Ada King to trash.");
  await expect(page.locator(".toast-action")).toHaveText("Undo");
  await expect(page.locator("#empty-state")).toBeVisible();
  await expect(page.locator("#table-wrap")).toBeHidden();

  expect(issues).toEqual([]);
});

test("shows the server error when an email is already in use", async ({ page }) => {
  // The browser logs expected 4xx responses as console errors; only the conflict is allowed.
  const issues = trackBrowserErrors(page, [/409 \(Conflict\)/]);
  const email = `duplicate-${Date.now()}@example.com`;

  await waitForApp(page);

  for (let attempt = 0; attempt < 2; attempt += 1) {
    await openCreateDialog(page);
    await page.locator("#first-name").fill("Ada");
    await page.locator("#last-name").fill("Lovelace");
    await page.locator("#email").fill(email);
    await page.locator("#save-button").click();

    if (attempt === 0) {
      await expect(page.locator("#customer-dialog")).toBeHidden();
      await expect(page.locator("#customer-rows")).toContainText(email);
    } else {
      await expect(page.locator("#form-error")).toBeVisible();
      await expect(page.locator("#form-error")).toContainText("already exists");
      await page.getByRole("button", { name: "Cancel" }).click();
      await expect(page.locator("#discard-warning")).toBeVisible();
      await page.locator("#discard-changes").click();
      await expect(page.locator("#customer-dialog")).toBeHidden();
    }
  }

  expect(issues).toEqual([]);
});

test("loads additional pages beyond the first fifty customers", async ({ page, request }) => {
  const issues = trackBrowserErrors(page);

  for (let index = 0; index < 51; index += 1) {
    const response = await request.post("/api/v1/customers", {
      data: {
        firstName: `Page${index}`,
        lastName: "Customer",
        email: `page-${index}@example.com`,
        status: "lead",
      },
    });
    expect(response.status()).toBe(201);
  }

  await waitForApp(page);
  await expect(page.locator("#result-count")).toContainText("50 of 51 customers");
  await expect(page.locator("#load-more")).toBeVisible();

  // A shared/reloaded first page must not jump to the cursor's next page.
  await page.reload();
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  await expect(page.locator("#customer-rows tr")).toHaveCount(50);
  await expect(page.locator("#result-count")).toContainText("50 of 51 customers");

  await page.locator("#load-more").click();
  await expect(page.locator("#result-count")).toContainText("51 customers");
  await expect(page.locator("#load-more")).toBeHidden();
  await expect
    .poll(() => new URL(page.url()).searchParams.get("offset"))
    .toBe("51");
  await page.reload();
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  await expect(page.locator("#customer-rows tr")).toHaveCount(51);

  expect(issues).toEqual([]);
});

test("surfaces a version conflict when another client updates first", async ({ page, request }) => {
  // The expected 412 response is logged by the browser as a console error.
  const issues = trackBrowserErrors(page, [/412 \(Precondition Failed\)/]);
  const email = `conflict-${Date.now()}@example.com`;

  const created = await request.post("/api/v1/customers", {
    data: {
      firstName: "Ada",
      lastName: "Lovelace",
      email,
      status: "lead",
    },
  });
  expect(created.status()).toBe(201);
  const customer = (await created.json()) as { id: number };

  await waitForApp(page);
  const row = page.locator("#customer-rows tr").filter({ hasText: email });
  await row.locator('button[data-action="edit"]').click();
  await page.locator("#last-name").fill("Local edit");

  await request.put(`/api/v1/customers/${customer.id}`, {
    data: {
      firstName: "Ada",
      lastName: "Remote edit",
      email,
      status: "active",
    },
  });

  await page.locator("#save-button").click();
  await expect(page.locator("#form-error")).toContainText("changed by someone else");
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator("#discard-warning")).toBeVisible();
  await page.locator("#discard-changes").click();

  expect(issues).toEqual([]);
});

test("keeps search, filters, sort and page state in the URL across reload and history", async ({
  page,
  request,
}) => {
  const issues = trackBrowserErrors(page);
  const run = unique("url");
  const alpha = await createCustomer(request, {
    firstName: "Alpha",
    lastName: `${run}-Alpha`,
    email: `${run}-alpha@example.com`,
    status: "active",
  });
  const beta = await createCustomer(request, {
    firstName: "Beta",
    lastName: `${run}-Beta`,
    email: `${run}-beta@example.com`,
    status: "lead",
  });

  await waitForApp(page);
  await searchFor(page, run);
  await expect(page.locator("#customer-rows tr")).toHaveCount(2);

  await setSort(page, "last_name");
  await expect.poll(() => new URL(page.url()).searchParams.get("sort")).toBe("last_name");

  await page.locator('.status-filter[data-status="active"]').click();
  await expect.poll(() => new URL(page.url()).searchParams.get("status")).toBe("active");
  await expect(page.locator("#customer-rows tr")).toHaveCount(1);
  await expect(page.locator("#customer-rows")).toContainText(alpha.email);
  await expect(page.locator("#customer-rows")).not.toContainText(beta.email);

  await page.reload();
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  await expect(page.locator("#search-input")).toHaveValue(run);
  await expect(page.locator("#customer-rows tr")).toHaveCount(1);
  await expect(page.locator("#customer-rows")).toContainText(alpha.email);
  await expect(page.locator('th[data-sort="last_name"]')).toHaveAttribute(
    "aria-sort",
    "ascending",
  );

  await page.locator('.status-filter[data-status="lead"]').click();
  await expect.poll(() => new URL(page.url()).searchParams.get("status")).toBe("lead");
  await expect(page.locator("#customer-rows tr")).toHaveCount(1);
  await expect(page.locator("#customer-rows")).toContainText(beta.email);

  await page.goBack();
  await expect.poll(() => new URL(page.url()).searchParams.get("status")).toBe("active");
  await expect(page.locator("#customer-rows")).toContainText(alpha.email);

  expect(issues).toEqual([]);
});

test("sorts by name, company and dates with aria-sort and URL state", async ({
  page,
  request,
}) => {
  const issues = trackBrowserErrors(page);
  const run = unique("sort");
  await createCustomer(request, {
    firstName: "Alpha",
    lastName: `${run}-Alpha`,
    email: `${run}-alpha@example.com`,
    company: "Zeta Works",
  });
  await createCustomer(request, {
    firstName: "Bravo",
    lastName: `${run}-Bravo`,
    email: `${run}-bravo@example.com`,
    company: "Acme Labs",
  });
  await createCustomer(request, {
    firstName: "Charlie",
    lastName: `${run}-Charlie`,
    email: `${run}-charlie@example.com`,
    company: "Midpoint",
  });

  await waitForApp(page);
  await searchFor(page, run);
  const rows = page.locator("#customer-rows tr");
  await expect(rows).toHaveCount(3);

  await setSort(page, "last_name");
  await expect(rows.first()).toContainText(`${run}-Alpha`);
  await expect(rows.last()).toContainText(`${run}-Charlie`);

  await setSort(page, "-last_name");
  await expect(rows.first()).toContainText(`${run}-Charlie`);
  await expect(rows.last()).toContainText(`${run}-Alpha`);

  await setSort(page, "company");
  await expect(rows.first()).toContainText("Acme Labs");
  await expect(rows.last()).toContainText("Zeta Works");
  await expect.poll(() => new URL(page.url()).searchParams.get("sort")).toBe("company");

  await setSort(page, "-created_at");

  expect(issues).toEqual([]);
});

test("opens a customer drawer with fields, links and history", async ({ page, request }) => {
  const issues = trackBrowserErrors(page);
  const run = unique("detail");
  const email = `${run}@example.com`;
  await createCustomer(request, {
    firstName: "Grace",
    lastName: run,
    email,
    phone: "+1 555 0199",
    company: "Compiler Co",
    status: "active",
    notes: "Prefers a phone call.",
  });

  await waitForApp(page);
  await searchFor(page, run);
  const row = page.locator("#customer-rows tr").first();
  await row.locator(".person-name").click();

  const drawer = page.locator("#detail-drawer");
  await expect(drawer).toBeVisible();
  await expect(drawer).toContainText(`Grace ${run}`);
  await expect(drawer).toContainText(email);
  await expect(drawer).toContainText("Compiler Co");
  await expect(drawer).toContainText("Prefers a phone call.");
  await expect(drawer).toContainText("Version");
  await expect(drawer.locator(`a[href="mailto:${email}"]`)).toBeVisible();
  await expect(drawer.locator('a[href^="tel:"]')).toBeVisible();

  await expect(page.locator("#detail-body .timeline")).toContainText("Created");

  await page.locator("#detail-edit").click();
  await expect(drawer).toBeHidden();
  await expect(page.locator("#customer-dialog")).toBeVisible();
  await expect(page.locator("#first-name")).toHaveValue("Grace");
  await page.locator("#last-name").fill(`${run}-Renamed`);
  await page.locator("#save-button").click();
  await expect(page.locator("#toast-region")).toContainText("Customer updated.");

  await page.locator("#customer-rows tr").first().locator(".person-name").click();
  await expect(drawer).toContainText("History");
  await expect(page.locator("#detail-body .timeline")).toContainText("Updated");
  await expect(page.locator("#detail-body .timeline")).toContainText("Last name:");
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();

  expect(issues).toEqual([]);
});

test("restores a soft-deleted customer from undo and from trash", async ({ page, request }) => {
  const issues = trackBrowserErrors(page);
  const run = unique("trash");
  const customer = await createCustomer(request, {
    firstName: "Trash",
    lastName: run,
    email: `${run}@example.com`,
    status: "lead",
  });

  await waitForApp(page);
  await searchFor(page, run);
  let row = page.locator("#customer-rows tr").filter({ hasText: customer.email });
  await row.locator('button[data-action="delete"]').click();
  await page.locator("#confirm-delete").click();
  await expect(page.locator("#toast-region")).toContainText(`Moved Trash ${run} to trash.`);
  await expect(row).toHaveCount(0);

  await page.locator(".toast-action").last().click();
  await expect(page.locator("#toast-region")).toContainText(`Trash ${run} restored.`);
  await expect(page.locator("#customer-rows")).toContainText(customer.email);

  row = page.locator("#customer-rows tr").filter({ hasText: customer.email });
  await row.locator('button[data-action="delete"]').click();
  await page.locator("#confirm-delete").click();
  await expect(page.locator("#customer-rows")).not.toContainText(customer.email);

  await page.locator("#trash-toggle").click();
  await expect.poll(() => new URL(page.url()).searchParams.get("deleted")).toBe("true");
  await expect(page.locator("#customer-rows tr")).toHaveCount(1);
  await expect(page.locator("#customer-rows .trash-flag")).toHaveText("In trash");
  await expect(page.locator("#result-count")).toContainText("in trash");

  row = page.locator("#customer-rows tr").filter({ hasText: customer.email });
  await row.locator('button[data-action="restore"]').click();
  await expect(page.locator("#toast-region")).toContainText(`Trash ${run} restored.`);
  await expect(page.locator("#customer-rows tr")).toHaveCount(0);
  await expect(page.locator("#empty-state")).toBeVisible();

  await page.locator("#trash-toggle").click();
  await expect(page.locator("#customer-rows")).toContainText(customer.email);

  expect(issues).toEqual([]);
});

test("bulk changes status, moves to trash and restores", async ({ page, request }) => {
  const issues = trackBrowserErrors(page);
  const run = unique("bulk");
  for (let index = 0; index < 3; index += 1) {
    await createCustomer(request, {
      firstName: `Bulk${index}`,
      lastName: `${run}-${index}`,
      email: `${run}-${index}@example.com`,
      status: "lead",
    });
  }

  await waitForApp(page);
  await searchFor(page, run);
  let rows = page.locator("#customer-rows tr");
  await expect(rows).toHaveCount(3);

  const checkboxes = page.locator(".row-checkbox");
  for (let index = 0; index < 3; index += 1) {
    await checkboxes.nth(index).check();
  }
  await expect(page.locator("#bulk-bar")).toBeVisible();
  await expect(page.locator("#bulk-count")).toHaveText("3");

  await page.locator("#bulk-status").selectOption("active");
  await page.locator("#bulk-status-apply").click();
  await expect(page.locator("#toast-region")).toContainText("3 updated.");
  await expect(page.locator("#bulk-bar")).toBeHidden();
  await expect(rows.first()).toContainText("Active");

  for (let index = 0; index < 3; index += 1) {
    await checkboxes.nth(index).check();
  }
  await page.locator("#bulk-delete").click();
  await expect(page.locator("#toast-region")).toContainText("3 updated.");
  await expect(page.locator("#customer-rows tr")).toHaveCount(0);

  await page.locator("#trash-toggle").click();
  await expect(page.locator("#customer-rows tr")).toHaveCount(3);
  await expect(page.locator("#bulk-status-group")).toBeHidden();
  for (let index = 0; index < 3; index += 1) {
    await checkboxes.nth(index).check();
  }
  await page.locator("#bulk-restore").click();
  await expect(page.locator("#toast-region")).toContainText("3 updated.");
  await expect(page.locator("#customer-rows tr")).toHaveCount(0);

  await page.locator("#trash-toggle").click();
  await expect(page.locator("#customer-rows tr")).toHaveCount(3);

  expect(issues).toEqual([]);
});

test("exports filtered customers and imports a JSON file", async ({ page, request }) => {
  const issues = trackBrowserErrors(page);
  const run = unique("port");
  const first = await createCustomer(request, {
    firstName: "Export",
    lastName: run,
    email: `${run}-export@example.com`,
    company: "Export Co",
  });

  await waitForApp(page);
  await searchFor(page, run);

  const csvDownloadPromise = page.waitForEvent("download");
  await page.locator("#export-menu summary").click();
  await page.getByRole("button", { name: "Export as CSV" }).click();
  const csvDownload = await csvDownloadPromise;
  expect(csvDownload.suggestedFilename()).toBe("customers.csv");
  const csv = await readFile(await csvDownload.path(), "utf8");
  expect(csv).toContain("first_name,last_name,email");
  expect(csv).toContain(first.email);

  const jsonDownloadPromise = page.waitForEvent("download");
  await page.locator("#export-menu summary").click();
  await page.getByRole("button", { name: "Export as JSON" }).click();
  const jsonDownload = await jsonDownloadPromise;
  expect(jsonDownload.suggestedFilename()).toBe("customers.json");
  const exported = JSON.parse(await readFile(await jsonDownload.path(), "utf8")) as Array<{
    email: string;
  }>;
  expect(exported.some((customer) => customer.email === first.email)).toBe(true);

  const importEmail = `${run}-import@example.com`;
  const inputs = [
    {
      firstName: "Imported",
      lastName: "Person",
      email: importEmail,
      company: "Import Co",
      status: "lead",
    },
  ];
  await page.setInputFiles("#import-file", {
    name: "customers.json",
    mimeType: "application/json",
    buffer: Buffer.from(JSON.stringify(inputs)),
  });
  // The file is validated with a dry run before anything is written.
  await expect(page.locator("#toast-region")).toContainText("1 customer ready to import.");
  await page.locator(".toast-action").last().click();
  await expect(page.locator("#toast-region")).toContainText("Imported 1 customer.");
  await expect(page.locator("#customer-rows")).toContainText(importEmail);

  await page.setInputFiles("#import-file", {
    name: "bad.json",
    mimeType: "application/json",
    buffer: Buffer.from(
      JSON.stringify([{ firstName: "", lastName: "", email: "not-an-email" }]),
    ),
  });
  await expect(page.locator("#toast-region")).toContainText("no valid rows");

  await page.setInputFiles("#import-file", {
    name: "more.csv",
    mimeType: "text/csv",
    buffer: Buffer.from(
      "first_name,last_name,email,status\nCSV,Person,csv-import@example.com,lead\n",
    ),
  });
  await expect(page.locator("#toast-region")).toContainText("ready to import");
  await page.locator(".toast-action").last().click();
  await expect(page.locator("#toast-region")).toContainText("Imported 1 customer.");
  await searchFor(page, "csv-import");
  await expect(page.locator("#customer-rows")).toContainText("csv-import@example.com");

  await page.setInputFiles("#import-file", {
    name: "broken.json",
    mimeType: "application/json",
    buffer: Buffer.from("{not json"),
  });
  await expect(page.locator("#toast-region")).toContainText("not valid JSON");

  expect(issues).toEqual([]);
});

test("validates fields inline and guards unsaved changes", async ({ page }) => {
  const issues = trackBrowserErrors(page);
  await waitForApp(page);
  await openCreateDialog(page);

  await expect(page.locator("#email")).toHaveAttribute(
    "aria-describedby",
    "email-error",
  );

  await page.locator("#save-button").click();
  await expect(page.locator("#first-name-error")).toBeVisible();
  await expect(page.locator("#first-name-error")).toHaveText("First name is required.");
  await expect(page.locator("#last-name-error")).toBeVisible();
  await expect(page.locator("#email-error")).toHaveText("Email is required.");
  await expect(page.locator("#email")).toHaveAttribute("aria-invalid", "true");

  await page.locator("#first-name").fill("Ada");
  await page.locator("#last-name").fill("Lovelace");
  await page.locator("#email").fill("not-an-email");
  await page.locator("#save-button").click();
  await expect(page.locator("#email-error")).toContainText("Enter a valid email address");

  await page.locator("#email").fill(`valid-${Date.now()}@example.com`);
  await page.locator("#company").evaluate((element: HTMLInputElement) => {
    element.removeAttribute("maxlength");
    element.value = "x".repeat(161);
    element.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await page.locator("#save-button").click();
  await expect(page.locator("#company-error")).toContainText("160 characters or fewer");
  await expect(page.locator("#company")).toHaveAttribute("aria-invalid", "true");

  await page.locator("#company").fill("Ok Company");
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator("#discard-warning")).toBeVisible();
  await expect(page.locator("#customer-dialog")).toBeVisible();

  await page.locator("#keep-editing").click();
  await expect(page.locator("#discard-warning")).toBeHidden();

  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator("#discard-warning")).toBeVisible();
  await page.locator("#discard-changes").click();
  await expect(page.locator("#customer-dialog")).toBeHidden();

  expect(issues).toEqual([]);
});

test("persists dark mode, follows the system preference and stays accessible", async ({
  page,
}) => {
  const issues = trackBrowserErrors(page);
  await page.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
  await page.goto("/");
  await page.evaluate(() => window.localStorage.removeItem("customer-hub-theme"));
  await page.reload();
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");

  await page.locator("#theme-toggle").click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await expect(page.locator("#theme-toggle")).toHaveAttribute("aria-pressed", "true");
  expect(
    await page.evaluate(() => window.localStorage.getItem("customer-hub-theme")),
  ).toBe("dark");

  await page.reload();
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");

  // The bootstrap in <head> applies the stored theme before first paint; assert the
  // final text colour so axe never measures a stale light-theme fallback.
  await expect(page.locator("#empty-title")).toHaveCSS("color", "rgb(238, 240, 250)");
  const darkResults = await new AxeBuilder({ page }).analyze();
  expect(darkResults.violations).toEqual([]);

  await page.evaluate(() => window.localStorage.removeItem("customer-hub-theme"));
  await page.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
  await page.reload();
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");

  expect(issues).toEqual([]);
});

test("shows an offline banner and retries the current view", async ({ page, context }) => {
  const issues = trackBrowserErrors(page, [
    /Failed to fetch/i,
    /ERR_INTERNET_DISCONNECTED/i,
    /net::ERR/i,
    /NetworkError/i,
    /NS_ERROR_OFFLINE/i,
    /WebKit encountered an internal error/i,
    /Failed to load resource/i,
  ]);
  await waitForApp(page);

  await context.setOffline(true);
  await page.locator('.status-filter[data-status="active"]').click();
  await expect(page.locator("#offline-banner")).toBeVisible();
  await expect(page.locator("#retry-button")).toBeVisible();
  await expect(page.locator("#api-status-text")).toContainText("Offline");

  await page.locator("#retry-button").click();
  await expect(page.locator("#offline-banner")).toBeVisible();

  await context.setOffline(false);
  await expect(page.locator("#offline-message")).toContainText("Connection restored");
  await page.locator("#retry-button").click();
  await expect(page.locator("#offline-banner")).toBeHidden();
  await expect(page.locator("#api-status-text")).toHaveText("API connected");

  expect(issues).toEqual([]);
});

test("supports keyboard row activation, skip navigation and 200% zoom", async ({ page }) => {
  const issues = trackBrowserErrors(page);
  const run = unique("keys");
  const created = await createCustomer(page.request, {
    firstName: "Keyboard",
    lastName: run,
    email: `${run}@example.com`,
  });

  await waitForApp(page);
  await searchFor(page, run);
  const row = page.locator("#customer-rows tr").first();
  await row.focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#detail-drawer")).toBeVisible();
  await expect(page.locator("#detail-body")).toContainText(created.email);
  await page.keyboard.press("Escape");

  await page.setViewportSize({ width: 720, height: 900 });
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          document.documentElement.scrollWidth -
          document.documentElement.clientWidth,
      ),
    )
    .toBeLessThanOrEqual(1);

  await page.goto("/");
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  const skipLink = page.locator(".skip-link");
  // WebKit does not always place the first Tab in the document; focus the
  // link explicitly so the navigation behavior is still covered.
  await skipLink.focus();
  await expect(skipLink).toBeFocused();
  await expect(skipLink).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/#customers$/);

  expect(issues).toEqual([]);
});

test("validates, stores and clears an optional API token", async ({ page }) => {
  await waitForApp(page);
  await page.locator("#token-button").click();
  await expect(page.locator("#token-dialog")).toBeVisible();

  await page.locator("#api-token").fill("short");
  await page.locator("#token-save").click();
  await expect(page.locator("#token-error")).toContainText("at least 16 characters");
  await expect(page.locator("#api-token")).toHaveAttribute("aria-invalid", "true");
  await expect(page.locator("#token-dialog")).toBeVisible();

  await page.locator("#api-token").fill("a-token-with-enough-length");
  await page.locator("#token-save").click();
  await expect(page.locator("#toast-region")).toContainText("API token saved.");

  await page.reload();
  await page.locator("#token-button").click();
  await expect(page.locator("#api-token")).toHaveValue("a-token-with-enough-length");
  await page.locator("#token-clear").click();
  await expect(page.locator("#toast-region")).toContainText("API token cleared.");
});

test("downloads exports through the authenticated API client", async ({ page }) => {
  await waitForApp(page);
  await page.evaluate(() =>
    localStorage.setItem("customerHubToken", "a-token-with-enough-length"),
  );

  let authorization = "";
  await page.route("**/api/v1/customers/export*", async (route) => {
    authorization = route.request().headers()["authorization"] ?? "";
    await route.fulfill({
      status: 200,
      contentType: "text/csv",
      body: "id,email\n1,ada@example.com\n",
    });
  });

  await page.locator("#export-menu summary").click();
  const downloadPromise = page.waitForEvent("download");
  await page.getByRole("button", { name: "Export as CSV" }).click();
  const download = await downloadPromise;

  expect(download.suggestedFilename()).toBe("customers.csv");
  expect(authorization).toBe("Bearer a-token-with-enough-length");
  await expect(page.locator("#toast-region")).toContainText("Exported customers as CSV");
});

test("recovers from a list error with the retry action", async ({ page }) => {
  let failed = false;
  await page.route("**/api/v1/customers?*", async (route) => {
    if (failed) {
      await route.continue();
      return;
    }
    failed = true;
    await route.fulfill({
      status: 500,
      contentType: "application/json",
      body: JSON.stringify({ error: "Database unavailable.", code: "internal_error" }),
    });
  });

  await page.goto("/");
  await expect(page.locator("#empty-title")).toHaveText("Couldn’t load customers");
  await expect(page.locator("#empty-copy")).toContainText("Database unavailable.");
  await expect(page.locator("#empty-action")).toHaveText("Try again");
  await expect(page.locator("#api-status-text")).toContainText("issue");

  await page.locator("#empty-action").click();
  await expect(page.locator("#empty-title")).toHaveText("No customers yet");
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
});

test("retries a failed history request in the detail drawer", async ({
  page,
  request,
}) => {
  const customer = await createCustomer(request, { firstName: "History" });
  let failed = false;
  await page.route("**/api/v1/customers/*/history", async (route) => {
    if (failed) {
      await route.continue();
      return;
    }
    failed = true;
    await route.fulfill({
      status: 500,
      contentType: "application/json",
      body: JSON.stringify({ error: "History is unavailable.", code: "internal_error" }),
    });
  });

  await waitForApp(page);
  await page
    .locator(`tr[data-customer-id="${customer.id}"] .person-name`)
    .click();
  await expect(page.locator("#detail-body")).toContainText("History is unavailable.");
  await page.getByRole("button", { name: "Retry history" }).click();
  await expect(page.locator(".timeline-item").first()).toBeVisible();
});

test("has no accessibility violations", async ({ page }) => {
  const issues = trackBrowserErrors(page);
  await waitForApp(page);

  const results = await new AxeBuilder({ page }).analyze();

  expect(results.violations).toEqual([]);
  expect(issues).toEqual([]);
});

test("has no accessibility violations in dialogs, drawer and bulk bar", async ({
  page,
  request,
}) => {
  const issues = trackBrowserErrors(page);
  await waitForApp(page);

  await page.locator("#add-customer").click();
  await expect(page.locator("#customer-dialog")).toBeVisible();
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  await page.keyboard.press("Escape");

  const first = await createCustomer(request, { firstName: "Axe", lastName: unique("axe") });
  await createCustomer(request, { firstName: "Bulk", lastName: unique("axe") });
  await page.reload();
  await expect(page.locator("#api-status-text")).toHaveText("API connected");
  await expect(page.locator("#result-count")).not.toContainText("Loading");

  const row = page.locator("#customer-rows tr").filter({ hasText: first.email });
  await row.locator(".person-name").click();
  await expect(page.locator("#detail-drawer")).toBeVisible();
  await expect(page.locator("#detail-body")).toContainText("History");
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  await page.keyboard.press("Escape");

  await page.locator(".row-checkbox").first().check();
  await expect(page.locator("#bulk-bar")).toBeVisible();
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);

  await page.locator("#customer-rows tr").first().locator('button[data-action="delete"]').click();
  await expect(page.locator("#delete-dialog")).toBeVisible();
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);

  expect(issues).toEqual([]);
});

test("loads older history pages from the detail drawer", async ({ page, request }) => {
  const issues = trackBrowserErrors(page);
  const run = unique("history-page");
  const created = await createCustomer(request, {
    firstName: "History",
    lastName: run,
    email: `${run}@example.com`,
  });

  for (let index = 0; index < 55; index += 1) {
    const response = await request.patch(`/api/v1/customers/${created.id}`, {
      data: { notes: `note ${index}` },
    });
    expect(response.ok()).toBeTruthy();
  }

  await waitForApp(page);
  await searchFor(page, run);
  await page
    .locator("#customer-rows tr")
    .filter({ hasText: created.email })
    .locator(".person-name")
    .click();
  await expect(page.locator("#detail-drawer")).toBeVisible();
  await expect(page.locator("#detail-body")).toContainText("50 events");
  await expect(page.locator('[data-action="history-more"]')).toBeVisible();

  await page.locator('[data-action="history-more"]').click();
  await expect(page.locator("#detail-body")).toContainText("56 events");
  await expect(page.locator(".timeline-item")).toHaveCount(56);

  expect(issues).toEqual([]);
});
