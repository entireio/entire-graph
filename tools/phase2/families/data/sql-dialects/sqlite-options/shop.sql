-- Table options and column clauses that only SQLite has.
CREATE TABLE orders (id INTEGER PRIMARY KEY AUTOINCREMENT, total REAL NOT NULL) STRICT;
CREATE TABLE order_tags (order_id INTEGER, tag TEXT, PRIMARY KEY (order_id, tag)) WITHOUT ROWID;
CREATE VIEW tagged AS SELECT order_id FROM order_tags;
