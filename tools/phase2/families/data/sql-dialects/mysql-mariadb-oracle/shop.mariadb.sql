SET sql_mode=ORACLE;
CREATE TABLE orders (id INT, note VARCHAR2(20), n NUMBER(9));
DELIMITER $$
CREATE OR REPLACE PACKAGE shop AS
  TYPE limits IS RECORD (top INT);
  PROCEDURE helper(a IN INT);
  FUNCTION total(a INT) RETURN INT;
END;
$$
CREATE OR REPLACE PACKAGE BODY shop AS
  calls_made INT := 0;
  PROCEDURE helper(a IN INT) AS
    v INT;
    CURSOR c IS SELECT id FROM orders;
  BEGIN
    UPDATE orders SET note = 'x' || a WHERE id = a;
    FOR r IN (SELECT id FROM orders) LOOP v := r.id; END LOOP;
    IF a > 1 THEN NULL; ELSIF a = 0 THEN v := 2; END IF;
  EXCEPTION
    WHEN NO_DATA_FOUND THEN NULL;
  END helper;
  FUNCTION total(a INT) RETURN INT IS
  BEGIN
    helper(a);
    RETURN a;
  END;
BEGIN
  calls_made := 1;
END;
$$
CREATE PROCEDURE run AS
  v INT := 0;
BEGIN
  <<again>>
  v := shop.total(1);
  GOTO again;
END;
$$
DELIMITER ;
