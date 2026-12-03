export const PAGE_SIZE = 50;

/** Must match the server's implicit sort so cursors stay valid. */
export const DEFAULT_SORT = "-created_at";

export const SORT_FIELDS = [
  "created_at",
  "updated_at",
  "last_name",
  "first_name",
  "email",
  "company",
  "status",
];

export const STATUS_VALUES = ["all", "lead", "active", "inactive"];

export const MAX_QUERY_LENGTH = 200;

export const THEME_STORAGE_KEY = "customer-hub-theme";
