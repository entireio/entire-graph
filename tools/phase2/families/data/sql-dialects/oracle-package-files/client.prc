CREATE OR REPLACE PROCEDURE client IS
  n NUMBER;
BEGIN
  n := shop.open_orders();
  shop.wrapped_later;
  dbms_output.put_line(n);
END;
/
