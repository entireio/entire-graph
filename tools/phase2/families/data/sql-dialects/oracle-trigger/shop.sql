-- A standalone trigger that calls a standalone procedure.
CREATE TABLE orders (id NUMBER PRIMARY KEY, total NUMBER NOT NULL);

CREATE OR REPLACE PROCEDURE helper(a NUMBER) IS
BEGIN
  DBMS_OUTPUT.PUT_LINE(a);
END helper;
/
CREATE OR REPLACE TRIGGER orders_changed
AFTER INSERT ON orders
FOR EACH ROW
BEGIN
  helper(:NEW.id);
END orders_changed;
/
