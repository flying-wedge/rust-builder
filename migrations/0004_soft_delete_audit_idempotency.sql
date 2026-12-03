-- Rebuild the table so soft-deleted rows do not block reuse of an email address.
-- The original UNIQUE(email) constraint is replaced by a partial unique index over
-- active (not deleted) rows.
CREATE TABLE customers_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    first_name  TEXT NOT NULL,
    last_name   TEXT NOT NULL,
    email       TEXT NOT NULL COLLATE NOCASE,
    phone       TEXT,
    company     TEXT,
    status      TEXT NOT NULL DEFAULT 'lead'
                    CHECK (status IN ('lead', 'active', 'inactive')),
    notes       TEXT,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    version     INTEGER NOT NULL DEFAULT 1,
    search_text TEXT NOT NULL DEFAULT '',
    deleted_at  TEXT
);

INSERT INTO customers_new
    (id, first_name, last_name, email, phone, company, status, notes,
     created_at, updated_at, version, search_text)
SELECT
    id, first_name, last_name, email, phone, company, status, notes,
    created_at, updated_at, version, search_text
FROM customers;

DROP TABLE customers;
ALTER TABLE customers_new RENAME TO customers;

CREATE UNIQUE INDEX idx_customers_email_active
    ON customers (email) WHERE deleted_at IS NULL;
CREATE INDEX idx_customers_created_at
    ON customers (created_at DESC);
CREATE INDEX idx_customers_status
    ON customers (status);
CREATE INDEX idx_customers_name
    ON customers (last_name, first_name);
CREATE INDEX idx_customers_created_at_id
    ON customers (created_at DESC, id DESC);
CREATE INDEX idx_customers_status_created_at
    ON customers (status, created_at DESC, id DESC);
CREATE INDEX idx_customers_deleted_at
    ON customers (deleted_at);

CREATE TABLE customer_events (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    customer_id INTEGER NOT NULL,
    action      TEXT NOT NULL,
    before_json TEXT,
    after_json  TEXT,
    request_id  TEXT,
    created_at  TEXT NOT NULL
);
CREATE INDEX idx_customer_events_customer_created
    ON customer_events (customer_id, created_at DESC);

CREATE TABLE idempotency_keys (
    key           TEXT PRIMARY KEY,
    method        TEXT NOT NULL,
    path          TEXT NOT NULL,
    status        INTEGER NOT NULL,
    response_json TEXT NOT NULL,
    created_at    TEXT NOT NULL
);
