-- Standalone routines, alternative literals, MERGE and dynamic SQL.
CREATE TABLE stock (sku VARCHAR2(20) PRIMARY KEY, qty NUMBER(10,2));
CREATE TABLE deliveries (sku VARCHAR2(20), qty NUMBER);

CREATE OR REPLACE FUNCTION normalize_sku (p_sku IN VARCHAR2)
  RETURN VARCHAR2
  DETERMINISTIC
IS
  quoted VARCHAR2(50) := q'[it's; BEGIN fake(); END;]';
  braced VARCHAR2(50) := Q'{DELETE FROM stock; '}';
  marked NVARCHAR2(50) := nq'!don't!';
BEGIN
  /* a comment /* does not nest: fake(); */
  RETURN UPPER(p_sku) || ''''; -- it's done
END normalize_sku;
/
CREATE OR REPLACE PROCEDURE receive_all (p_done OUT NUMBER)
AS
  TYPE sku_list IS TABLE OF stock.sku%TYPE;
  skus sku_list;
BEGIN
  SELECT sku BULK COLLECT INTO skus FROM deliveries;
  MERGE INTO stock s
  USING (SELECT sku, SUM(qty) AS qty FROM deliveries GROUP BY sku) d
  ON (s.sku = normalize_sku(d.sku))
  WHEN MATCHED THEN UPDATE SET s.qty = s.qty + d.qty
  WHEN NOT MATCHED THEN INSERT (sku, qty) VALUES (d.sku, d.qty);
  EXECUTE IMMEDIATE 'DELETE FROM deliveries WHERE normalize_sku(sku) IS NULL';
  p_done := SQL%ROWCOUNT;
  skus.DELETE;
  DBMS_OUTPUT.PUT_LINE('done');
END receive_all;
/
CREATE OR REPLACE PROCEDURE java_sleep (ms NUMBER)
AS LANGUAGE JAVA NAME 'java.lang.Thread.sleep(long)';
/
CREATE OR REPLACE PROCEDURE put_line (line VARCHAR2) IS
  done NUMBER;
BEGIN
  java_sleep(1);
  receive_all(done);
END;
/
