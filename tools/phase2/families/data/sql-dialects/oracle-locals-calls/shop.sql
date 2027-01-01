-- As oracle-package. The second routine declares a local variable.
CREATE OR REPLACE PACKAGE shop AS
  PROCEDURE helper(a NUMBER);
  PROCEDURE run(a NUMBER);
END shop;
/
CREATE OR REPLACE PACKAGE BODY shop AS
  PROCEDURE helper(a NUMBER) IS
  BEGIN
    DBMS_OUTPUT.PUT_LINE(a);
  END helper;
  PROCEDURE run(a NUMBER) IS
    wanted NUMBER := a;
  BEGIN
    helper(wanted);
  END run;
END shop;
/
