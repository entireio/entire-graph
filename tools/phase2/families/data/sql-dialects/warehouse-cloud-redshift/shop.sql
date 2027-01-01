-- Distribution and sort keys, external tables, late binding and PL/pgSQL.
CREATE TABLE shop.users (id BIGINT IDENTITY(1, 1) ENCODE az64 DISTKEY SORTKEY, name VARCHAR(20) ENCODE zstd) BACKUP NO;
CREATE TABLE IF NOT EXISTS shop."Orders" (id BIGINT, user_id BIGINT REFERENCES shop.users (id), items SUPER)
DISTSTYLE KEY DISTKEY (user_id) COMPOUND SORTKEY (id, user_id);
CREATE TABLE shop.orders_empty (LIKE shop.orders INCLUDING DEFAULTS);
CREATE TEMP TABLE big_orders DISTKEY (id) AS SELECT TOP 10 * FROM shop.orders;
SELECT id INTO shop.order_ids FROM shop.orders;
CREATE EXTERNAL TABLE spectrum.sales (id INT) PARTITIONED BY (day DATE)
ROW FORMAT DELIMITED FIELDS TERMINATED BY '\t' STORED AS TEXTFILE
LOCATION 's3://bucket/sales/' TABLE PROPERTIES ('numRows' = '170000');

CREATE OR REPLACE VIEW shop.large_orders AS
WITH recent AS (SELECT o.id, o.user_id, i.sku FROM shop.orders o, o.items i)
SELECT u.name::VARCHAR, LISTAGG(recent.sku, ',') WITHIN GROUP (ORDER BY recent.id) AS skus
FROM recent LEFT JOIN shop.users u ON u.id = recent.user_id GROUP BY 1
WITH NO SCHEMA BINDING;
CREATE MATERIALIZED VIEW shop.totals BACKUP NO DISTSTYLE ALL AUTO REFRESH YES AS SELECT COUNT(*) AS n FROM shop.orders;

CREATE FUNCTION shop.f_double(float) RETURNS float STABLE AS $$ SELECT $1 * 2 $$ LANGUAGE sql;
CREATE FUNCTION shop.f_slug(a varchar) RETURNS varchar IMMUTABLE AS $$
  return f_double(a) or "it's"  # from users
$$ LANGUAGE plpythonu;
CREATE EXTERNAL FUNCTION shop.f_score(INT) RETURNS INT STABLE LAMBDA 'score' IAM_ROLE default;
CREATE OR REPLACE PROCEDURE shop.purge(a IN INTEGER) AS $body$
DECLARE
  n INT := 0;
  r RECORD;
BEGIN
  SELECT INTO n COUNT(*) FROM shop.users;
  FOR r IN SELECT id FROM shop.order_ids LOOP
    DELETE FROM shop.orders WHERE id = r.id;
  END LOOP;
  PERFORM f_double(n);
  EXECUTE 'DROP TABLE missing';
EXCEPTION WHEN OTHERS THEN
  RAISE INFO 'failed: %', SQLERRM;
END;
$body$ LANGUAGE plpgsql SECURITY DEFINER;
CREATE PROCEDURE shop.run() AS $$
BEGIN
  CALL shop.purge(1);
END;
$$ LANGUAGE plpgsql;
