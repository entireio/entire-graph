# Names in backticks, scripts, three kinds of literal and every routine form.
CREATE TABLE `acme-prod.shop.users` (id INT64 NOT NULL, tags ARRAY<STRUCT<k STRING, v INT64>>, PRIMARY KEY (id) NOT ENFORCED);

CREATE OR REPLACE TABLE `acme-prod.shop.orders` (
  id INT64 OPTIONS (description = 'the buyer\'s id'),
  user_id INT64 REFERENCES `acme-prod.shop.users` (id) NOT ENFORCED,
  total NUMERIC(10, 2),
)
PARTITION BY RANGE_BUCKET(id, GENERATE_ARRAY(0, 100, 10))
CLUSTER BY id
OPTIONS (labels = [('team', 'shop')]);

CREATE TABLE `acme-prod.shop.orders_backup` CLONE acme-prod.shop.orders;
CREATE SNAPSHOT TABLE `acme-prod.shop.orders_snapshot` CLONE `acme-prod`.shop.orders;
CREATE TABLE `acme-prod.shop.orders_empty` LIKE `acme-prod.shop.orders`;
CREATE EXTERNAL TABLE `acme-prod.shop.uploads` OPTIONS (format = "CSV", uris = ['gs://bucket/*.csv']);
CREATE TEMP TABLE big_orders AS SELECT * EXCEPT (user_id) FROM `acme-prod.shop.orders` WHERE total > 100;

CREATE OR REPLACE VIEW `acme-prod.shop.latest_orders` AS
WITH ranked AS (SELECT o.id, o.total, o.user_id FROM `acme-prod.shop.orders` AS o)
SELECT ranked.id, tag.k, ARRAY(SELECT x FROM UNNEST([1, 2]) AS x WITH OFFSET AS pos ORDER BY pos) AS xs
FROM ranked
JOIN `acme-prod.shop.users` AS u ON u.id = ranked.user_id, u.tags AS tag
WHERE REGEXP_CONTAINS(tag.k, r'^\d+\'s$')
QUALIFY ROW_NUMBER() OVER (PARTITION BY ranked.id ORDER BY total DESC) = 1;

CREATE MATERIALIZED VIEW `acme-prod.shop.totals` OPTIONS (enable_refresh = true) AS
SELECT user_id, SUM(total) AS total FROM `acme-prod.shop.orders` GROUP BY user_id;

CREATE TEMP FUNCTION doubled(x INT64) RETURNS INT64 AS (x * 2);
CREATE FUNCTION shop.spent(who INT64) AS ((SELECT SUM(doubled(1)) FROM `acme-prod.shop.orders` WHERE user_id = who));
CREATE FUNCTION shop.slug(name STRING) RETURNS STRING LANGUAGE js AS """
  return doubled(name) + "it's"; // SELECT 1 FROM users
""";
CREATE TABLE FUNCTION shop.orders_of(who INT64) AS SELECT * FROM `acme-prod.shop.orders` WHERE user_id = who;

CREATE OR REPLACE PROCEDURE shop.refresh(OUT n INT64)
BEGIN
  DECLARE i INT64 DEFAULT 0;
  WHILE i < 2 DO
    IF EXISTS (SELECT 1 FROM `acme-prod.shop.users`) THEN
      SET i = doubled(i) + 1;
    END IF;
  END WHILE;
  INSERT INTO `acme-prod.shop.orders_backup` (id) SELECT id FROM `acme-prod.shop.orders`;
END;

CREATE PROCEDURE shop.nightly()
BEGIN
  DECLARE n INT64;
  CALL shop.refresh(n);
END;
