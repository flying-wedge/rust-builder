import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["tests/js/**/*.test.js"],
    environment: "node",
    coverage: {
      // `app.js` is the integration shell and still boots through the browser suite; it is
      // exercised by tests/js/app.test.js but excluded from the measured total until it is split
      // into unit-testable modules (tracked as ARCH-5).
      exclude: ["**/app.js", "static/swagger/**"],
    },
  },
});
