import { defineConfig, devices } from "@playwright/test";

const port = Number(process.env.E2E_PORT ?? 3100);
const baseURL = `http://127.0.0.1:${port}`;
const database = process.env.E2E_DATABASE ?? "data/e2e.db";

export default defineConfig({
  testDir: "./tests/e2e",
  // All projects share one server and one SQLite database, and each test's
  // beforeEach clears the active customers, so projects must not run concurrently.
  fullyParallel: false,
  workers: 1,
  timeout: 30_000,
  expect: { timeout: 5_000 },
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI
    ? [["list"], ["junit", { outputFile: "test-results/e2e-junit.xml" }]]
    : "list",
  use: {
    baseURL,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    // Disable transitions so axe measures final colours rather than mid-fade blends; the app
    // honours prefers-reduced-motion by collapsing animation durations.
    reducedMotion: "reduce",
  },
  projects: [
    { name: "desktop", use: { ...devices["Desktop Chrome"] } },
    {
      name: "mobile-android",
      // Latest Pixel generation in Playwright: Pixel 10 Pro XL (Android 16, 448pt
      // viewport). Its width is above the app's 430px breakpoint, so it covers the
      // large-phone layout.
      use: { ...devices["Pixel 10 Pro XL"] },
    },
    {
      name: "mobile-ios",
      // Latest iPhone generation in Playwright: iPhone 17 (iOS 18.7 WebKit, 402pt
      // viewport). The narrower width exercises the small-phone breakpoint that
      // the Android project (448pt) does not. bypassCSP is needed because
      // axe-core injects a helper stylesheet that style-src 'self' blocks in
      // WebKit; CSP is still enforced by the Chromium projects.
      use: { ...devices["iPhone 17"], bypassCSP: true },
    },
    {
      name: "webkit",
      // Playwright/axe inject a helper stylesheet; the app's strict CSP is asserted
      // separately in the API integration tests.
      use: { ...devices["Desktop Safari"], bypassCSP: true },
    },
    ...(process.env.PLAYWRIGHT_FIREFOX === "1"
      ? [{ name: "firefox", use: { ...devices["Desktop Firefox"] } }]
      : []),
  ],
  webServer: {
    command: `bash -c 'rm -f ${database} ${database}-wal ${database}-shm && STATIC_DIR=static HOST=127.0.0.1 PORT=${port} DATABASE_URL=sqlite://${database} ./target/debug/customer-hub'`,
    url: `${baseURL}/api/v1/health`,
    reuseExistingServer: false,
    timeout: 60_000,
  },
});
