const SVG_NS = "http://www.w3.org/2000/svg";

/**
 * Static, trusted icon path data. All icons are stroke based so they inherit
 * `currentColor` from the surrounding UI.
 *
 * @type {Record<string, string[]>}
 */
const ICONS = {
  edit: ["M12 20h9", "M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z"],
  trash: [
    "M3 6h18",
    "M8 6V4h8v2",
    "M19 6l-1 14H6L5 6",
    "M10 11v5",
    "M14 11v5",
  ],
  restore: [
    "M3 12a9 9 0 1 0 3-6.7",
    "M3 4v5h5",
  ],
  check: ["m5 12 4.5 4.5L19 7"],
  cross: ["m6 6 12 12", "M18 6 6 18"],
  sun: [
    "M12 2v2",
    "M12 20v2",
    "M4.9 4.9l1.4 1.4",
    "M17.7 17.7l1.4 1.4",
    "M2 12h2",
    "M20 12h2",
    "M4.9 19.1l1.4-1.4",
    "M17.7 6.3l1.4-1.4",
  ],
  moon: ["M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8Z"],
  download: ["M12 3v12", "m7 10 5 5 5-5", "M5 21h14"],
  upload: ["M12 21V9", "m7 14 5-5 5 5", "M5 3h14"],
  retry: ["M3 12a9 9 0 1 0 3-6.7", "M3 4v5h5"],
  copy: [
    "M9 9h10v10a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2V9Z",
    "M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1",
  ],
  mail: ["M4 5h16v14H4Z", "m4 6 8 6 8-6"],
  phone: [
    "M22 16.9v3a2 2 0 0 1-2.2 2 19.8 19.8 0 0 1-8.6-3.1 19.5 19.5 0 0 1-6-6A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1 1 .4 2 .7 2.9a2 2 0 0 1-.5 2.1L8.1 9.9a16 16 0 0 0 6 6l1.2-1.2a2 2 0 0 1 2.1-.5c.9.3 1.9.6 2.9.7a2 2 0 0 1 1.7 2Z",
  ],
  plus: ["M12 5v14", "M5 12h14"],
  arrow: ["m9 18 6-6-6-6"],
};

/**
 * @param {string} name
 * @param {{ className?: string }} [options]
 */
export function icon(name, { className = "icon" } = {}) {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("focusable", "false");
  if (className) {
    svg.setAttribute("class", className);
  }

  for (const pathData of ICONS[name] ?? ICONS.arrow) {
    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("d", pathData);
    svg.append(path);
  }

  return svg;
}

export function hasIcon(name) {
  return Object.hasOwn(ICONS, name);
}
