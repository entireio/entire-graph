-- Simple, compound, INSTEAD OF, CALL and schema triggers.
CREATE TABLE orders (id NUMBER PRIMARY KEY, total NUMBER);
CREATE TABLE order_log (id NUMBER);
CREATE OR REPLACE VIEW open_orders AS SELECT id, total FROM orders WHERE total > 0;

CREATE OR REPLACE PROCEDURE note_order(p_id NUMBER) IS
BEGIN
  INSERT INTO order_log (id) VALUES (p_id);
END note_order;
/
CREATE OR REPLACE TRIGGER orders_changed
AFTER INSERT OR UPDATE OF total ON orders
REFERENCING NEW AS fresh OLD AS stale
FOR EACH ROW
WHEN (fresh.total > 0)
DECLARE
  n NUMBER;
BEGIN
  IF INSERTING THEN
    note_order(:fresh.id);
  END IF;
END orders_changed;
/
CREATE OR REPLACE TRIGGER orders_compound
FOR INSERT ON orders
COMPOUND TRIGGER
  ids NUMBER := 0;
  AFTER EACH ROW IS
  BEGIN
    ids := ids + 1;
  END AFTER EACH ROW;
  AFTER STATEMENT IS
  BEGIN
    DELETE FROM order_log WHERE id < ids;
    note_order(ids);
  END AFTER STATEMENT;
END orders_compound;
/
CREATE OR REPLACE TRIGGER open_orders_insert
INSTEAD OF INSERT ON open_orders
BEGIN
  INSERT INTO orders (id, total) VALUES (:NEW.id, :NEW.total);
END;
/
CREATE OR REPLACE TRIGGER orders_call
BEFORE DELETE ON orders
FOR EACH ROW
CALL note_order(:OLD.id)
/
CREATE OR REPLACE TRIGGER signed_on
AFTER LOGON ON SCHEMA
BEGIN
  note_order(0);
END signed_on;
/
