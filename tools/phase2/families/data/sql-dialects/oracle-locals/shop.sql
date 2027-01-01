-- As oracle-dml. The second routine also declares a local variable.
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
    wanted NUMBER := a;
  BEGIN
    helper(wanted);
  END run;
END shop;
/
