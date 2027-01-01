-- Distribution and sort keys, and a stored procedure.
CREATE TABLE orders (id INTEGER ENCODE az64, total DECIMAL(10, 2)) DISTSTYLE KEY DISTKEY (id) SORTKEY (id);

CREATE VIEW large_orders AS SELECT id, total FROM public.orders WHERE total > 100 WITH NO SCHEMA BINDING;

CREATE OR REPLACE PROCEDURE helper(a INTEGER) AS $$
BEGIN
  DELETE FROM orders WHERE id = a;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE PROCEDURE run(a INTEGER) AS $$
BEGIN
  CALL helper(a);
END;
$$ LANGUAGE plpgsql;
