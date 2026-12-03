/**
 * Apply the stored (or system) theme before the first paint.
 *
 * `app.js` is a deferred module, so waiting for it would briefly render the
 * light palette on a dark page and can leave engines measuring stale colours.
 * Keep this file dependency-free and load it synchronously from <head>.
 */
(() => {
  const storageKey = "customer-hub-theme";
  let stored = null;
  try {
    stored = window.localStorage.getItem(storageKey);
  } catch {
    // Private mode or a blocked storage API: fall back to the system preference.
  }

  const prefersDark = window.matchMedia?.("(prefers-color-scheme: dark)")?.matches;
  const theme = stored === "light" || stored === "dark" ? stored : prefersDark ? "dark" : "light";
  document.documentElement.dataset.theme = theme;
  document.documentElement.style.colorScheme = theme;
})();
