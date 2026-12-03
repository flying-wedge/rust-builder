export const statusLabels = {
  lead: "Lead",
  active: "Active",
  inactive: "Inactive",
};

const dateFormatter = new Intl.DateTimeFormat(undefined, {
  month: "short",
  day: "numeric",
  year: "numeric",
});

const dateTimeFormatter = new Intl.DateTimeFormat(undefined, {
  month: "short",
  day: "numeric",
  year: "numeric",
  hour: "numeric",
  minute: "2-digit",
});

export function initialsFor(customer) {
  const first = (customer.firstName ?? "").trim();
  const last = (customer.lastName ?? "").trim();
  const initials = `${first.charAt(0)}${last.charAt(0)}`.toUpperCase();
  return initials || "?";
}

export function customerName(customer) {
  return (
    `${customer?.firstName ?? ""} ${customer?.lastName ?? ""}`.trim() || "Unnamed customer"
  );
}

export function formatDate(value) {
  if (!value) {
    return "—";
  }
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "—" : dateFormatter.format(date);
}

export function formatDateTime(value) {
  if (!value) {
    return "—";
  }
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "—" : dateTimeFormatter.format(date);
}

export function formatNumber(value) {
  return new Intl.NumberFormat().format(Number(value) || 0);
}

export function statusLabel(status) {
  return statusLabels[status] ?? statusLabels.inactive;
}

const eventLabels = {
  create: "Created",
  replace: "Updated",
  patch: "Updated",
  status: "Status changed",
  delete: "Moved to trash",
  restore: "Restored from trash",
  import: "Imported",
};

export function eventLabel(action) {
  return eventLabels[action] ?? "Changed";
}

export function formatValue(value) {
  if (value === null || value === undefined || value === "") {
    return "—";
  }
  if (typeof value === "boolean") {
    return value ? "Yes" : "No";
  }
  return String(value);
}
