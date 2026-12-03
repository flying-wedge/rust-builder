import {
  customerName,
  eventLabel,
  formatDateTime,
  formatValue,
  initialsFor,
  statusLabel,
  statusLabels,
} from "./format.js";
import { element } from "./render.js";

const changeLabels = {
  firstName: "First name",
  lastName: "Last name",
  email: "Email",
  phone: "Phone",
  company: "Company",
  status: "Status",
  notes: "Notes",
};

/**
 * Render the customer detail drawer from the current state. The app keeps the
 * drawer open while history loads, so every pass replaces the body safely.
 *
 * @param {Record<string, any>} elements
 * @param {Record<string, any>} state
 */
export function renderDetail(elements, state) {
  const customer = state.detailCustomer;
  if (!customer || !elements.detailBody) {
    return;
  }

  const id = Number(customer.id);
  const name = customerName(customer);
  const status = Object.hasOwn(statusLabels, customer.status) ? customer.status : "inactive";
  const deleted = Boolean(customer.deletedAt);

  if (elements.detailKicker) {
    elements.detailKicker.textContent = `Customer #${id}`;
  }

  const identity = element("div", "detail-identity");
  const avatar = element("span", "avatar avatar-lg", initialsFor(customer));
  avatar.dataset.tone = String(Math.abs(id) % 6);
  avatar.setAttribute("aria-hidden", "true");

  const identityCopy = element("div", "detail-identity-copy");
  identityCopy.append(
    element("h2", "detail-title", name),
    element("p", "detail-subtitle", deleted ? "In trash · restorable" : "Active record"),
  );

  const badge = element("span", "badge");
  badge.dataset.status = status;
  const dot = document.createElement("i");
  dot.setAttribute("aria-hidden", "true");
  badge.append(dot, document.createTextNode(statusLabel(status)));

  identity.append(avatar, identityCopy, badge);

  const grid = element("dl", "detail-grid");
  grid.append(
    detailField("Email", emailValue(customer)),
    detailField("Phone", phoneValue(customer)),
    detailField("Company", customer.company || "—"),
    detailField("Status", statusLabel(status)),
    detailField("Version", String(customer.version ?? "—")),
    detailField("Customer ID", `#${id}`),
    detailField("Created", formatDateTime(customer.createdAt)),
    detailField("Updated", formatDateTime(customer.updatedAt)),
  );

  const notes = element("section", "detail-notes");
  notes.append(element("h3", "", "Notes"));
  notes.append(
    element(
      "p",
      customer.notes ? "detail-notes-copy" : "detail-notes-copy is-empty",
      customer.notes || "No notes yet.",
    ),
  );

  const meta = element("section", "detail-meta");
  if (deleted) {
    const trashNote = element("p", "detail-trash-note");
    trashNote.append(
      document.createTextNode("Moved to trash "),
      element("time", "", formatDateTime(customer.deletedAt)),
      document.createTextNode(". Restore it to put it back in the directory."),
    );
    meta.append(trashNote);
  }

  elements.detailBody.replaceChildren(identity, grid, notes, meta, historySection(state));

  elements.detailBody.scrollTop = 0;

  if (elements.detailEdit) elements.detailEdit.hidden = deleted;
  if (elements.detailDelete) elements.detailDelete.hidden = deleted;
  if (elements.detailRestore) elements.detailRestore.hidden = !deleted;
  if (elements.detailCopy) elements.detailCopy.disabled = !customer.email;
}

function detailField(label, value) {
  const wrapper = element("div", "detail-field");
  wrapper.append(element("dt", "", label), element("dd", "", ""));
  const target = wrapper.querySelector("dd");
  if (typeof value === "string") {
    target.textContent = value;
  } else if (value) {
    target.append(value);
  }
  return wrapper;
}

function emailValue(customer) {
  if (!customer.email) {
    return "—";
  }
  const wrapper = element("span", "detail-value-row");
  const link = document.createElement("a");
  link.href = `mailto:${customer.email}`;
  link.textContent = customer.email;
  link.rel = "noreferrer";
  wrapper.append(link);
  return wrapper;
}

function phoneValue(customer) {
  if (!customer.phone) {
    return "—";
  }
  const wrapper = element("span", "detail-value-row");
  const link = document.createElement("a");
  link.href = `tel:${customer.phone.replace(/[^\d+]/g, "")}`;
  link.textContent = customer.phone;
  wrapper.append(link);
  return wrapper;
}

function historySection(state) {
  const section = element("section", "detail-history");
  const header = element("div", "detail-section-header");
  header.append(element("h3", "", "History"));

  if (state.detailHistoryLoading) {
    header.append(element("span", "detail-history-status", "Loading…"));
  } else if (!state.detailHistoryError) {
    header.append(
      element(
        "span",
        "detail-history-status",
        `${state.detailHistory?.length ?? 0} event${state.detailHistory?.length === 1 ? "" : "s"}`,
      ),
    );
  }

  section.append(header);

  if (state.detailHistoryLoading) {
    const loading = element("div", "timeline-loading");
    loading.append(element("span", "skeleton skeleton-medium"));
    section.append(loading);
    return section;
  }

  if (state.detailHistoryError) {
    const error = element("div", "timeline-error");
    error.append(
      element("p", "", state.detailHistoryError),
      historyRetryButton(),
    );
    section.append(error);
    return section;
  }

  const events = Array.isArray(state.detailHistory) ? state.detailHistory : [];
  if (events.length === 0) {
    section.append(element("p", "timeline-empty", "No history recorded yet."));
    return section;
  }

  const list = element("ol", "timeline");
  for (const event of events) {
    list.append(timelineItem(event));
  }
  section.append(list);
  if (state.detailNextBefore) {
    const more = document.createElement("button");
    more.type = "button";
    more.className = "button button-ghost button-small history-more";
    more.dataset.action = "history-more";
    more.textContent = "Load older events";
    more.disabled = Boolean(state.detailHistoryLoading);
    section.append(more);
  }
  return section;
}

function historyRetryButton() {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "button button-ghost button-small";
  button.dataset.action = "retry-history";
  button.textContent = "Retry history";
  return button;
}

function timelineItem(event) {
  const item = element("li", "timeline-item");

  const marker = element("span", "timeline-marker");
  marker.setAttribute("aria-hidden", "true");

  const copy = element("div", "timeline-copy");
  const heading = element("div", "timeline-heading");
  heading.append(
    element("strong", "", eventLabel(event.action)),
    element("time", "", formatDateTime(event.createdAt)),
  );

  copy.append(heading);

  const changes = changedFields(event.before, event.after);
  if (changes.length > 0) {
    const list = element("ul", "timeline-changes");
    for (const change of changes) {
      list.append(element("li", "", change));
    }
    copy.append(list);
  } else if (event.action === "delete") {
    copy.append(element("p", "timeline-note", "Moved out of the active directory."));
  } else if (event.action === "restore") {
    copy.append(element("p", "timeline-note", "Returned to the active directory."));
  }

  if (event.requestId) {
    copy.append(element("p", "timeline-request", `Request ${event.requestId}`));
  }

  item.append(marker, copy);
  return item;
}

/**
 * Describe the fields that differ between two audit snapshots.
 *
 * @param {Record<string, any> | null | undefined} before
 * @param {Record<string, any> | null | undefined} after
 */
export function changedFields(before, after) {
  if (!before || !after) {
    return [];
  }

  const changes = [];
  for (const [key, label] of Object.entries(changeLabels)) {
    const previous = before[key];
    const next = after[key];
    if (JSON.stringify(previous) === JSON.stringify(next)) {
      continue;
    }
    changes.push(`${label}: ${shortValue(previous)} → ${shortValue(next)}`);
  }
  return changes;
}

function shortValue(value) {
  const text = formatValue(value);
  return text.length > 70 ? `${text.slice(0, 67)}…` : text;
}
