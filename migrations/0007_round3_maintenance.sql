-- Round-3 performance and maintenance support.
--
-- History pages order by event id, but the existing `(customer_id, created_at DESC)`
-- index cannot serve that ordering; without this index SQLite walks the primary key
-- backwards across every customer's events.
CREATE INDEX IF NOT EXISTS idx_customer_events_customer_id
    ON customer_events (customer_id, id DESC);

-- Duplicate detection groups by these expressions; expression indexes keep the
-- scan on the index instead of the table.
CREATE INDEX IF NOT EXISTS idx_customers_phone_key
    ON customers (lower(trim(phone)))
    WHERE deleted_at IS NULL AND phone IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_customers_name_key
    ON customers (lower(trim(first_name) || ' ' || trim(last_name)))
    WHERE deleted_at IS NULL;

-- Append-only record of destructive maintenance runs (purge, vacuum) so an
-- operator can answer "what removed those rows, when, and how many?".
CREATE TABLE IF NOT EXISTS maintenance_events (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    action      TEXT NOT NULL,
    details_json TEXT,
    actor       TEXT,
    created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_maintenance_events_created
    ON maintenance_events (created_at);
