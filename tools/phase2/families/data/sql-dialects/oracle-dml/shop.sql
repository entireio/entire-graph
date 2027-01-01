-- As oracle-package. One routine writes a table.
CREATE TABLE orders (id NUMBER PRIMARY KEY, total NUMBER NOT NULL);

CREATE OR REPLACE PACKAGE shop AS
  PROCEDURE helper(a NUMBER);
  PROCEDURE run(a NUMBER);
END shop;
/
CREATE OR REPLACE PACKAGE BODY shop AS
  PROCEDURE helper(a NUMBER) IS
  BEGIN
    UPDATE orders SET total = 0 WHERE id = a;
  END helper;
  PROCEDURE run(a NUMBER) IS
  BEGIN
    helper(a);
  END run;
END shop;
/
