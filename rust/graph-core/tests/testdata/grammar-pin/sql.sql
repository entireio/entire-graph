-- Valid SQL constructs that the pinned grammar must keep.
-- pin: function add_amount
-- pin: index accounts_owner
-- pin: table accounts
-- pin: view rich
CREATE TABLE accounts (
  id BIGINT PRIMARY KEY,
  owner TEXT NOT NULL,
  balance NUMERIC(12, 2) DEFAULT 0
);

CREATE VIEW rich AS
SELECT id, owner FROM accounts WHERE balance > 1000;

CREATE INDEX accounts_owner ON accounts (owner);

CREATE FUNCTION add_amount(a NUMERIC, b NUMERIC) RETURNS NUMERIC
LANGUAGE sql
AS $$ SELECT a + b $$;

WITH totals AS (SELECT owner, SUM(balance) AS s FROM accounts GROUP BY owner)
SELECT * FROM totals;
