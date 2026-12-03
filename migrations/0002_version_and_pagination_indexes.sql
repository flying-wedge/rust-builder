ALTER TABLE customers ADD COLUMN version INTEGER NOT NULL DEFAULT 1;

CREATE INDEX IF NOT EXISTS idx_customers_created_at_id
    ON customers (created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_customers_status_created_at
    ON customers (status, created_at DESC, id DESC);
