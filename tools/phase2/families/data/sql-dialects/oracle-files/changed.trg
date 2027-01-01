CREATE OR REPLACE TRIGGER changed AFTER INSERT ON orders
BEGIN
  helper(1);
END changed;
/
