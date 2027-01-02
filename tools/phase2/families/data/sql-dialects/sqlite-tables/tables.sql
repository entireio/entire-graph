-- Table options, generated columns, loose names and virtual tables.
CREATE TABLE customers (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT COLLATE NOCASE NOT NULL ON CONFLICT IGNORE) STRICT;
CREATE TABLE IF NOT EXISTS main.orders (
  id INT NOT NULL,
  customer_id INT REFERENCES customers (id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
  net REAL,
  gross REAL GENERATED ALWAYS AS (net * 1.2) STORED,
  label TEXT AS (id || ':' || net) VIRTUAL,
  PRIMARY KEY (id, customer_id),
  CONSTRAINT known FOREIGN KEY (customer_id) REFERENCES customers
) WITHOUT ROWID, STRICT;
CREATE TABLE bare (a, b DEFAULT -1, c);
CREATE TABLE "Order Lines" ([line no] INTEGER, `text` TEXT, 'note' BLOB DEFAULT x'00');
CREATE TEMP TABLE picked AS SELECT id FROM orders WHERE net BETWEEN 1 AND 2;
CREATE VIRTUAL TABLE docs USING fts5(title, body, tokenize = "porter ascii", prefix='2 3');
CREATE VIRTUAL TABLE IF NOT EXISTS boxes USING rtree(id, min_x, max_x);
CREATE UNIQUE INDEX IF NOT EXISTS orders_net ON orders (net DESC, id) WHERE net IS NOT NULL;
CREATE VIEW totals (customer, total) AS
  SELECT c.name, sum(o.gross) FILTER (WHERE o.net > 0) OVER (PARTITION BY c.id)
  FROM customers AS c JOIN "orders" o ON o.customer_id = c.id, [Order Lines];
CREATE VIEW found AS SELECT title FROM docs('hello') WHERE title GLOB 'a*' UNION SELECT name FROM customers;
ALTER TABLE customers ADD COLUMN region TEXT;
