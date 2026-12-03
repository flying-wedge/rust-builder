import { expect, test } from "@playwright/test";

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    (window as unknown as { __cspViolations: string[] }).__cspViolations = [];
    document.addEventListener("securitypolicyviolation", (event) => {
      (window as unknown as { __cspViolations: string[] }).__cspViolations.push(
        event.violatedDirective,
      );
    });
  });
});

test("serves Swagger UI backed by the OpenAPI document without CSP violations", async ({
  page,
}) => {
  const pageErrors: string[] = [];
  page.on("pageerror", (error) => pageErrors.push(error.message));

  await page.goto("/swagger.html");
  await expect(page.locator(".swagger-ui .info .title")).toContainText(
    "Customer Hub API",
    { timeout: 15_000 },
  );
  await expect(page.getByText("List customers", { exact: true })).toBeVisible();
  await expect(page.getByText("Create a customer", { exact: true })).toBeVisible();

  const violations = await page.evaluate(
    () => (window as unknown as { __cspViolations: string[] }).__cspViolations,
  );
  expect(pageErrors).toEqual([]);
  expect(violations).toEqual([]);
});
