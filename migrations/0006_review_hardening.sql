-- Indexes shaped for the active/trash split, plus columns for request binding
-- and audit attribution.
--
-- The old `deleted_at` index was almost entirely NULL and the planner preferred
-- it over the sort indexes, forcing a temp B-tree on every default list page.
-- Partial indexes scoped to `deleted_at IS NULL` (active) and
-- `deleted_at IS NOT NULL` (trash) are both smaller and usable for ordering.

-- Idempotency payload binding: replay only when the request body matches.
ALTER TABLE idempotency_keys ADD COLUMN request_hash TEXT;

-- Optional actor attribution for audit events (proxy identity or token name).
ALTER TABLE customer_events ADD COLUMN actor TEXT;

CREATE INDEX IF NOT EXISTS idx_customers_active_created
    ON customers (created_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customers_active_updated
    ON customers (updated_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customers_active_name
    ON customers (last_name, first_name, id) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customers_active_first
    ON customers (first_name, id) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customers_active_company
    ON customers (company, id) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customers_active_status
    ON customers (status, id) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customers_active_status_created
    ON customers (status, created_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_customers_trashed
    ON customers (deleted_at, created_at DESC, id DESC) WHERE deleted_at IS NOT NULL;

-- Replaced by the partial indexes above; keeping both would only slow writes.
DROP INDEX IF EXISTS idx_customers_deleted_at;
DROP INDEX IF EXISTS idx_customers_created_at;
DROP INDEX IF EXISTS idx_customers_created_at_id;
DROP INDEX IF EXISTS idx_customers_status;
DROP INDEX IF EXISTS idx_customers_status_created_at;
DROP INDEX IF EXISTS idx_customers_name;

-- Bounds the opportunistic idempotency prune and supports retention queries.
CREATE INDEX IF NOT EXISTS idx_idempotency_created_at
    ON idempotency_keys (created_at);

-- Supports audit retention and the events feed ordering.
CREATE INDEX IF NOT EXISTS idx_customer_events_created_at
    ON customer_events (created_at);
CREATE INDEX IF NOT EXISTS idx_customer_events_action_created
    ON customer_events (action, created_at DESC);
