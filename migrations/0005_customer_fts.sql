-- FTS5 trigram index supports substring matching with Unicode case folding.
-- `search_text` remains as a fallback for queries shorter than three characters.
CREATE VIRTUAL TABLE customer_search USING fts5(
    first_name,
    last_name,
    email,
    company,
    phone,
    content='customers',
    content_rowid='id',
    tokenize='trigram'
);

INSERT INTO customer_search
    (rowid, first_name, last_name, email, company, phone)
SELECT id, first_name, last_name, email, coalesce(company, ''), coalesce(phone, '')
FROM customers;

CREATE TRIGGER customer_search_ai AFTER INSERT ON customers BEGIN
    INSERT INTO customer_search
        (rowid, first_name, last_name, email, company, phone)
    VALUES
        (new.id, new.first_name, new.last_name, new.email,
         coalesce(new.company, ''), coalesce(new.phone, ''));
END;

CREATE TRIGGER customer_search_ad AFTER DELETE ON customers BEGIN
    INSERT INTO customer_search
        (customer_search, rowid, first_name, last_name, email, company, phone)
    VALUES
        ('delete', old.id, old.first_name, old.last_name, old.email,
         coalesce(old.company, ''), coalesce(old.phone, ''));
END;

CREATE TRIGGER customer_search_au AFTER UPDATE ON customers BEGIN
    INSERT INTO customer_search
        (customer_search, rowid, first_name, last_name, email, company, phone)
    VALUES
        ('delete', old.id, old.first_name, old.last_name, old.email,
         coalesce(old.company, ''), coalesce(old.phone, ''));
    INSERT INTO customer_search
        (rowid, first_name, last_name, email, company, phone)
    VALUES
        (new.id, new.first_name, new.last_name, new.email,
         coalesce(new.company, ''), coalesce(new.phone, ''));
END;
