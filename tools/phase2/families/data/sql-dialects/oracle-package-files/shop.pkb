CREATE OR REPLACE PACKAGE BODY "SHOP" AS
  PROCEDURE note IS BEGIN NULL; END;

  PROCEDURE add_order(
    p_id    IN orders.id%TYPE,
    p_total NUMBER) IS
  BEGIN
    INSERT INTO "ORDERS" VALUES (p_id, p_total);
    note;
  END;

  PROCEDURE add_order(p_name VARCHAR2) IS BEGIN NULL; END;

  FUNCTION open_orders RETURN NUMBER IS
    n NUMBER;
  BEGIN
    SELECT COUNT(*) INTO n FROM orders;
    RETURN n;
  END;
END shop;
/
