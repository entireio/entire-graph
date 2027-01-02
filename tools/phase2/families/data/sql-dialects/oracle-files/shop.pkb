CREATE OR REPLACE PACKAGE BODY shop AS
  PROCEDURE run(a NUMBER) IS
  BEGIN
    helper(a);
  END run;
END shop;
/
