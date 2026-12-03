CREATE TABLE IF NOT EXISTS customers (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    first_name  TEXT NOT NULL,
    last_name   TEXT NOT NULL,
    email       TEXT NOT NULL COLLATE NOCASE UNIQUE,
    phone       TEXT,
    company     TEXT,
    status      TEXT NOT NULL DEFAULT 'lead'
                    CHECK (status IN ('lead', 'active', 'inactive')),
    notes       TEXT,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_customers_created_at
    ON customers (created_at DESC);

CREATE INDEX IF NOT EXISTS idx_customers_status
    ON customers (status);

CREATE INDEX IF NOT EXISTS idx_customers_name
    ON customers (last_name, first_name);
