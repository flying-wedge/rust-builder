import { THEME_STORAGE_KEY } from "./constants.js";

/** @param {unknown} value @returns {"light" | "dark" | null} */
export function normalizeTheme(value) {
  return value === "light" || value === "dark" ? value : null;
}

/** @param {Storage | null | undefined} [storage] */
export function getStoredTheme(storage) {
  try {
    return normalizeTheme(storage?.getItem(THEME_STORAGE_KEY));
  } catch {
    return null;
  }
}

/**
 * @param {"light" | "dark"} theme
 * @param {Storage | null | undefined} [storage]
 */
export function storeTheme(theme, storage) {
  try {
    storage?.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // Private mode or a blocked storage API should not break the page.
  }
}

/**
 * Resolve the effective theme: an explicit preference wins, otherwise follow
 * the operating system.
 *
 * @param {unknown} preference
 * @param {boolean} prefersDark
 * @returns {"light" | "dark"}
 */
export function resolveTheme(preference, prefersDark) {
  return normalizeTheme(preference) ?? (prefersDark ? "dark" : "light");
}

/** @param {"light" | "dark"} theme @returns {"light" | "dark"} */
export function nextTheme(theme) {
  return theme === "dark" ? "light" : "dark";
}

/**
 * Apply the theme to the document root. Also keeps the browser UI in step via
 * `color-scheme`.
 *
 * @param {"light" | "dark"} theme
 * @param {HTMLElement | null} [root]
 */
export function applyTheme(theme, root = document.documentElement) {
  if (!root) {
    return;
  }
  const effective = normalizeTheme(theme) ?? "light";
  root.dataset.theme = effective;
  root.style.colorScheme = effective;
}
