ALTER TABLE customers ADD COLUMN search_text TEXT NOT NULL DEFAULT '';

-- Best-effort backfill for existing rows. New writes use Rust's Unicode-aware
-- lowercasing, which SQLite's ASCII-only lower() cannot provide.
UPDATE customers
SET search_text = lower(
    first_name || ' ' || last_name || ' ' || email || ' ' ||
    coalesce(company, '') || ' ' || coalesce(phone, '')
);
