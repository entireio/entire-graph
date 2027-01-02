-- Three-level names, Delta clauses, pipeline datasets and SQL routines.
CREATE TABLE IF NOT EXISTS main.shop.users (id BIGINT GENERATED ALWAYS AS IDENTITY, name STRING COMMENT "the buyer's name") USING DELTA;
CREATE OR REPLACE TABLE `main`.`shop`.`orders` (
  id BIGINT, user_id BIGINT, items ARRAY<STRUCT<sku: STRING, price: DOUBLE>>, day DATE,
  CONSTRAINT buyer FOREIGN KEY (user_id) REFERENCES main.shop.users (id)
) USING DELTA PARTITIONED BY (day) TBLPROPERTIES ('delta.appendOnly' = 'false') LOCATION 's3://bucket/orders';
CREATE TABLE main.shop.orders_backup SHALLOW CLONE main.shop.orders VERSION AS OF 3;
CREATE TABLE main.shop.orders_empty LIKE main.shop.orders;
CREATE TABLE main.shop.totals CLUSTER BY (user_id) AS SELECT * EXCEPT (n) FROM (SELECT user_id, count(*) AS n, sum(1) AS total FROM main.shop.orders GROUP BY ALL);
CREATE OR REFRESH STREAMING TABLE main.shop.events AS SELECT * FROM STREAM(main.shop.orders);

CREATE OR REPLACE VIEW main.shop.order_items (id COMMENT 'order', price) TBLPROPERTIES ('team' = 'shop') AS
SELECT o.id, main.shop.doubled(item.price)
FROM main.shop.orders o LATERAL VIEW OUTER explode(o.items) exploded AS item
LEFT ANTI JOIN main.shop.users u ON u.id = o.user_id
QUALIFY row_number() OVER (PARTITION BY o.id ORDER BY item.price) = 1;
CREATE MATERIALIZED VIEW main.shop.names AS FROM main.shop.users SELECT transform(array(name), x -> upper(x)) AS names;

CREATE OR REPLACE FUNCTION main.shop.doubled(x DOUBLE DEFAULT 1) RETURNS DOUBLE COMMENT 'it\'s twice' RETURN x * 2;
CREATE FUNCTION main.shop.orders_of(who BIGINT) RETURNS TABLE (id BIGINT) RETURN SELECT id FROM main.shop.orders WHERE user_id = who;
CREATE FUNCTION main.shop.slug(s STRING) RETURNS STRING LANGUAGE PYTHON AS $$
  return doubled(s)  # it's from users
$$;
CREATE PROCEDURE main.shop.refresh(IN a INT) LANGUAGE SQL SQL SECURITY INVOKER AS BEGIN
  DECLARE n INT DEFAULT 0;
  FOR r AS SELECT id FROM main.shop.users DO
    MERGE INTO main.shop.totals AS t USING main.shop.orders AS s ON t.user_id = s.user_id
    WHEN MATCHED THEN UPDATE SET * WHEN NOT MATCHED THEN INSERT *;
  END FOR;
END;
CREATE PROCEDURE main.shop.run() LANGUAGE SQL SQL SECURITY INVOKER AS BEGIN
  CALL main.shop.refresh(1);
END;
OPTIMIZE main.shop.orders ZORDER BY (id);
