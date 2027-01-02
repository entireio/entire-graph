-- A trigger body holds complete statements between BEGIN and END.
CREATE TABLE orders (id INTEGER PRIMARY KEY, total REAL NOT NULL);
CREATE TABLE audit_log (order_id INTEGER, noted_at TEXT);

CREATE TRIGGER orders_changed AFTER INSERT ON orders
BEGIN
  INSERT INTO audit_log (order_id, noted_at) VALUES (NEW.id, datetime('now'));
END;

CREATE VIEW large_orders AS SELECT id, total FROM orders WHERE total > 100;
