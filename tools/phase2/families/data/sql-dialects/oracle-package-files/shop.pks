CREATE OR REPLACE PACKAGE shop AS
  PROCEDURE add_order /* by id */ (
    p_id    orders.id%TYPE,
    p_total NUMBER DEFAULT 0);
  PROCEDURE add_order /* by name */ (p_name VARCHAR2);
  FUNCTION open_orders RETURN NUMBER;
  PROCEDURE wrapped_later;
END shop;
/
