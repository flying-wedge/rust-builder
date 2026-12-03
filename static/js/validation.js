export const MIN_TOKEN_LENGTH = 16;

export const FIELD_LIMITS = {
  firstName: 100,
  lastName: 100,
  email: 254,
  phone: 40,
  company: 160,
  notes: 4_000,
};

export const FIELD_ORDER = [
  "firstName",
  "lastName",
  "email",
  "phone",
  "company",
  "status",
  "notes",
];

export const FIELD_LABELS = {
  firstName: "First name",
  lastName: "Last name",
  email: "Email",
  phone: "Phone",
  company: "Company",
  status: "Status",
  notes: "Notes",
};

const EMAIL_PATTERN = /^[^\s@]+@[^\s@.]+(\.[^\s@.]+)+$/;
const VALID_STATUSES = ["lead", "active", "inactive"];

/** Count Unicode code points rather than UTF-16 code units. */
export function charLength(value) {
  return Array.from(String(value ?? "")).length;
}

/**
 * Mirrors the server's email rules closely enough to catch mistakes before a
 * request: one at sign, a non-empty local part, and a dotted domain.
 *
 * @param {string} value
 */
export function isValidEmail(value) {
  const email = String(value ?? "").trim();
  const hasWhitespaceOrControl = Array.from(email).some((character) => {
    const code = character.charCodeAt(0);
    return /\s/.test(character) || code < 32 || code === 127;
  });

  if (!email || email.length > 254 || hasWhitespaceOrControl) {
    return false;
  }

  const parts = email.split("@");
  if (parts.length !== 2) {
    return false;
  }

  const [local, domain] = parts;
  if (
    !local ||
    local.length > 64 ||
    local.startsWith(".") ||
    local.endsWith(".") ||
    local.includes("..")
  ) {
    return false;
  }

  if (
    !domain ||
    !domain.includes(".") ||
    domain.startsWith(".") ||
    domain.endsWith(".") ||
    domain.includes("..") ||
    !EMAIL_PATTERN.test(email)
  ) {
    return false;
  }

  return domain.split(".").every(
    (label) => label && label.length <= 63 && !label.startsWith("-") && !label.endsWith("-"),
  );
}

/**
 * Validate the customer dialog values and return one message per invalid field.
 *
 * @param {Record<string, unknown>} values
 * @returns {{ valid: boolean, errors: Record<string, string> }}
 */
export function validateCustomer(values = {}) {
  /** @type {Record<string, string>} */
  const errors = {};

  const first = String(values.firstName ?? "").trim();
  const last = String(values.lastName ?? "").trim();
  const email = String(values.email ?? "").trim();
  const phone = String(values.phone ?? "").trim();
  const company = String(values.company ?? "").trim();
  const notes = String(values.notes ?? "").trim();
  const status = String(values.status ?? "lead").trim();

  if (!first) {
    errors.firstName = "First name is required.";
  } else if (charLength(first) > FIELD_LIMITS.firstName) {
    errors.firstName = `First name must be ${FIELD_LIMITS.firstName} characters or fewer.`;
  }

  if (!last) {
    errors.lastName = "Last name is required.";
  } else if (charLength(last) > FIELD_LIMITS.lastName) {
    errors.lastName = `Last name must be ${FIELD_LIMITS.lastName} characters or fewer.`;
  }

  if (!email) {
    errors.email = "Email is required.";
  } else if (charLength(email) > FIELD_LIMITS.email) {
    errors.email = `Email must be ${FIELD_LIMITS.email} characters or fewer.`;
  } else if (!isValidEmail(email)) {
    errors.email = "Enter a valid email address, for example name@company.com.";
  }

  if (phone && charLength(phone) > FIELD_LIMITS.phone) {
    errors.phone = `Phone must be ${FIELD_LIMITS.phone} characters or fewer.`;
  }

  if (company && charLength(company) > FIELD_LIMITS.company) {
    errors.company = `Company must be ${FIELD_LIMITS.company} characters or fewer.`;
  }

  if (notes && charLength(notes) > FIELD_LIMITS.notes) {
    errors.notes = `Notes must be ${FIELD_LIMITS.notes} characters or fewer.`;
  }

  if (!VALID_STATUSES.includes(status)) {
    errors.status = "Choose a valid status.";
  }

  return { valid: Object.keys(errors).length === 0, errors };
}

/**
 * Validate the optional bearer token before storing it. An empty value is
 * valid because it means "clear the token".
 *
 * @param {string} value
 * @returns {string} an error message, or an empty string when valid
 */
export function validateApiToken(value) {
  const token = String(value ?? "").trim();
  if (!token) {
    return "";
  }
  if (token.length < MIN_TOKEN_LENGTH) {
    return `The token must be at least ${MIN_TOKEN_LENGTH} characters.`;
  }
  if (/\s/.test(token)) {
    return "The token must not contain whitespace.";
  }
  return "";
}

/**
 * Compare the current form values with the snapshot taken when the dialog opened.
 *
 * @param {Record<string, unknown>} current
 * @param {Record<string, unknown>} initial
 * @param {string[]} [fields]
 */
export function isFormDirty(current, initial, fields = FIELD_ORDER) {
  return fields.some((field) => String(current?.[field] ?? "") !== String(initial?.[field] ?? ""));
}
