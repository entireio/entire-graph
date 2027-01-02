-- Connector properties, quoted three-part names, pattern matching and SQL routines.
CREATE TABLE "hive"."shop"."users" (id bigint NOT NULL, name varchar COMMENT 'ends in a backslash \') WITH (format = 'ORC');
CREATE TABLE IF NOT EXISTS hive.shop.orders (id bigint, user_id bigint, prices array(double), item row(sku varchar, qty int), day date)
COMMENT 'one row per order' WITH (format = 'ORC', partitioned_by = ARRAY['day']);
CREATE TABLE hive.shop.orders_empty (LIKE hive.shop.orders INCLUDING PROPERTIES);
CREATE OR REPLACE TABLE hive.shop.totals (user_id, n) WITH (format = 'PARQUET') AS (SELECT user_id, count(*) FROM hive.shop.orders GROUP BY GROUPING SETS ((user_id), ())) WITH NO DATA;

CREATE OR REPLACE VIEW hive.shop.order_totals SECURITY INVOKER AS
WITH RECURSIVE n (i) AS (VALUES (1) UNION ALL SELECT i + 1 FROM n WHERE i < 3),
  named AS (SELECT * FROM hive.shop.users)
SELECT o.id, reduce(o.prices, 0e0, (total, price) -> total + price, total -> total) AS total, p.price
FROM hive.shop.orders FOR VERSION AS OF 3 AS o
CROSS JOIN UNNEST(o.prices) WITH ORDINALITY AS p (price, pos)
LEFT JOIN named ON named.id = o.user_id AND named.name IS DISTINCT FROM o.item.sku
OFFSET 1 ROW FETCH FIRST 5 ROWS ONLY;
CREATE MATERIALIZED VIEW hive.shop.runs GRACE PERIOD INTERVAL '1' HOUR AS
SELECT * FROM hive.shop.orders MATCH_RECOGNIZE (PARTITION BY user_id ORDER BY day MEASURES LAST(UP.id) AS last_id ONE ROW PER MATCH PATTERN (STRT UP+) DEFINE UP AS UP.id > PREV(UP.id)) AS m;

CREATE FUNCTION hive.shop.doubled(x bigint) RETURNS bigint DETERMINISTIC RETURN x * 2;
CREATE FUNCTION hive.shop.until_big(n bigint) RETURNS bigint
BEGIN
  DECLARE a bigint DEFAULT n;
  top: WHILE a < 100 DO
    SET a = hive.shop.doubled(a);
    IF a = 64 THEN LEAVE top; END IF;
  END WHILE;
  RETURN a;
END;
CREATE FUNCTION hive.shop.slug(s varchar) RETURNS varchar LANGUAGE PYTHON WITH (handler = 'slug') AS $$
def slug(s):
    return doubled(s)  # it's from users
$$;
INSERT INTO hive.shop.totals SELECT hive.shop.until_big(id), 1 FROM hive.shop.orders;
