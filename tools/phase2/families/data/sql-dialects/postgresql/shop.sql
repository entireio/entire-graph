-- plpgsql and SQL functions, a view, a trigger and both call forms.
CREATE TABLE orders (id integer PRIMARY KEY, total numeric NOT NULL);
CREATE TABLE audit_log (order_id integer, noted_at timestamptz DEFAULT now());

CREATE VIEW large_orders AS SELECT id, total FROM orders WHERE total > 100;

CREATE FUNCTION record_order(order_id integer) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO audit_log (order_id) VALUES (record_order.order_id);
END;
$$;

CREATE FUNCTION order_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  PERFORM record_order(NEW.id);
  RETURN NEW;
END;
$$;

CREATE FUNCTION order_total(wanted integer) RETURNS numeric LANGUAGE sql AS $$
  SELECT total FROM orders WHERE id = wanted;
$$;

CREATE TRIGGER orders_changed AFTER INSERT ON orders
  FOR EACH ROW EXECUTE FUNCTION order_changed();
