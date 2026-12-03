import { describe, expect, test } from "vitest";

import { THEME_STORAGE_KEY } from "../../static/js/constants.js";
import {
  applyTheme,
  getStoredTheme,
  nextTheme,
  normalizeTheme,
  resolveTheme,
  storeTheme,
} from "../../static/js/theme.js";

function memoryStorage(initial = {}) {
  const values = new Map(Object.entries(initial));
  return {
    getItem(key) {
      return values.has(key) ? values.get(key) : null;
    },
    setItem(key, value) {
      values.set(key, String(value));
    },
    values,
  };
}

describe("theme preference", () => {
  test("validates stored values", () => {
    expect(normalizeTheme("dark")).toBe("dark");
    expect(normalizeTheme("light")).toBe("light");
    expect(normalizeTheme("system")).toBeNull();
  });

  test("reads and writes the preference safely", () => {
    const storage = memoryStorage();
    expect(getStoredTheme(storage)).toBeNull();

    storeTheme("dark", storage);

    expect(storage.values.get(THEME_STORAGE_KEY)).toBe("dark");
    expect(getStoredTheme(storage)).toBe("dark");
  });

  test("survives a blocked storage API", () => {
    const broken = {
      getItem() {
        throw new Error("blocked");
      },
      setItem() {
        throw new Error("blocked");
      },
    };

    expect(getStoredTheme(broken)).toBeNull();
    expect(() => storeTheme("dark", broken)).not.toThrow();
  });
});

describe("theme resolution", () => {
  test("an explicit preference wins over the system", () => {
    expect(resolveTheme("light", true)).toBe("light");
    expect(resolveTheme("dark", false)).toBe("dark");
  });

  test("follows the system when there is no preference", () => {
    expect(resolveTheme(null, true)).toBe("dark");
    expect(resolveTheme(null, false)).toBe("light");
  });

  test("toggles between light and dark", () => {
    expect(nextTheme("light")).toBe("dark");
    expect(nextTheme("dark")).toBe("light");
  });

  test("writes data-theme and color-scheme", () => {
    const root = { dataset: {}, style: {} };

    applyTheme("dark", root);

    expect(root.dataset.theme).toBe("dark");
    expect(root.style.colorScheme).toBe("dark");
  });
});
