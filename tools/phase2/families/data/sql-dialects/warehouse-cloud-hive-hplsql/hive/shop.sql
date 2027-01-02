-- HPL/SQL, Hive's procedural language: routines, a package, cursors and handlers.
CREATE TABLE shop.orders (id INT, total INT);
CREATE TABLE shop.seen (id INT);

CREATE OR REPLACE FUNCTION doubled(n INT) RETURNS INT
IS
  result INT := 0;
BEGIN
  result := n * 2;
  RETURN result;
END;

CREATE PROCEDURE mark_seen(low IN INT, marked OUT INT)
BEGIN
  DECLARE n INT = 0;
  DECLARE EXIT HANDLER FOR SQLEXCEPTION
    SET n = -1;
  FOR r IN (SELECT id FROM shop.orders WHERE total > low) LOOP
    PRINT 'order ' || r.id;
    SET n = doubled(n);
  END LOOP;
  INSERT INTO shop.seen SELECT id FROM shop.orders;
  SET marked = n;
END;

CREATE PACKAGE BODY counters AS
  n INT := 0;
  PROCEDURE reset()
  IS
  BEGIN
    TRUNCATE TABLE shop.seen;
  END;
END;

CREATE PROCEDURE nightly()
BEGIN
  DECLARE marked INT;
  CALL counters.reset();
  CALL mark_seen(10, marked);
END;
