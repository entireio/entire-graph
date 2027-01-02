-- Forms that end or hold their code in an unusual way.
cle scre
CREATE SCHEMA AUTHORIZATION shop
  CREATE TABLE items (id NUMBER PRIMARY KEY, price NUMBER)
  CREATE VIEW cheap_items AS SELECT id FROM items WHERE price < 5
  GRANT SELECT ON cheap_items TO clerk;
CREATE TABLE prices (id NUMBER, price NUMBER);

CREATE OR REPLACE FUNCTION first_price RETURN NUMBER IS
DECLARE
  found NUMBER;
BEGIN
  SELECT MIN(price) INTO found FROM prices;
  RETURN found;
END;
/
CREATE FUNCTION second_max (n NUMBER) RETURN NUMBER
  PARALLEL_ENABLE AGGREGATE USING second_max_impl;
/
CREATE OR REPLACE FUNCTION js_round (n NUMBER) RETURN NUMBER
AS MLE LANGUAGE JAVASCRIPT
{{
  const text = "it's"; first_price();
  return Math.round(N);
}};
/
CREATE OR REPLACE MLE MODULE js_tools LANGUAGE JAVASCRIPT AS
export function greet(name) { let hello = 'hi'; return hello + name; }
/
CREATE JAVA CLASS USING BFILE (java_dir, 'Agent.class');
CREATE OR REPLACE VIEW rounded AS
WITH FUNCTION half(n NUMBER) RETURN NUMBER IS
BEGIN
  RETURN n / 2;
END;
SELECT half(price) AS price FROM prices
/
(SELECT id FROM items)
MINUS
(SELECT id FROM prices);
ALTER TABLESPACE users ADD DATAFILE 'users2.dbf' SIZE 5M AUTOEXTEND ON;
TRUNCATE CLUSTER prices;
CREATE OR REPLACE PROCEDURE clear_prices IS
BEGIN
  DELETE FROM prices WHERE price > first_price();
END;
/
SELECT * FROM items

CREATE TABLE old_items (id NUMBER REFERENCES items (id));
