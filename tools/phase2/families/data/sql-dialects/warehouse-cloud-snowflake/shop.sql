-- Case folding, every kind of table, Snowflake Scripting, streams and tasks.
CREATE OR REPLACE TABLE shop.users (id NUMBER(38, 0) AUTOINCREMENT, name VARCHAR COMMENT 'the buyer\'s name');
CREATE OR REPLACE TRANSIENT TABLE shop.orders (
  id NUMBER,
  user_id NUMBER,
  details VARIANT,
  CONSTRAINT buyer FOREIGN KEY (user_id) REFERENCES SHOP."USERS" (id) // not enforced
) CLUSTER BY (id) DATA_RETENTION_TIME_IN_DAYS = 1;
CREATE TABLE shop.orders_backup CLONE shop.orders AT (OFFSET => -3600);
CREATE TABLE shop.orders_empty LIKE shop.orders;
CREATE TABLE shop.audit (id NUMBER);
CREATE DYNAMIC TABLE shop.totals TARGET_LAG = '1 minute' WAREHOUSE = wh AS SELECT user_id, COUNT(*) AS n FROM shop.orders GROUP BY ALL;
CREATE EXTERNAL TABLE shop.uploads (id VARCHAR AS (value:c1::VARCHAR)) LOCATION = @shop.stage/in/ FILE_FORMAT = (TYPE = CSV);

CREATE OR REPLACE SECURE VIEW shop.order_items (id, sku) COPY GRANTS AS
SELECT o.id, item.value:sku::STRING AS sku
FROM shop.orders o, LATERAL FLATTEN(input => o.details:items) item
LEFT JOIN shop.users u ON u.id = o.user_id
QUALIFY ROW_NUMBER() OVER (PARTITION BY o.id ORDER BY sku) = 1;
CREATE MATERIALIZED VIEW shop.ids AS SELECT id FROM shop.orders;

CREATE STREAM shop.order_changes ON TABLE shop.orders APPEND_ONLY = TRUE;

CREATE FUNCTION shop.area(r FLOAT) RETURNS FLOAT AS 'pi() * r * r';
CREATE FUNCTION shop.js(a VARIANT) RETURNS VARIANT LANGUAGE JAVASCRIPT AS $$ return area("it's"); /* FROM users */ $$;
CREATE PROCEDURE shop.py() RETURNS STRING LANGUAGE PYTHON RUNTIME_VERSION = '3.11' PACKAGES = ('snowflake-snowpark-python') HANDLER = 'run' AS
$$
def run(session):
    return area(session)
$$;
CREATE OR REPLACE PROCEDURE shop.log_orders(a NUMBER) RETURNS VARCHAR LANGUAGE SQL EXECUTE AS CALLER AS
$$
DECLARE
  n FLOAT DEFAULT 0;
BEGIN
  n := area(2);
  INSERT INTO shop.audit (id) SELECT id FROM shop.orders WHERE id = :a;
  RETURN 'done';
EXCEPTION
  WHEN OTHER THEN RAISE;
END;
$$;
CREATE PROCEDURE shop.run() RETURNS INT LANGUAGE SQL AS
BEGIN
  CALL shop.log_orders(1);
  RETURN 1;
END;

CREATE TASK shop.nightly WAREHOUSE = wh SCHEDULE = '60 MINUTE' WHEN SYSTEM$STREAM_HAS_DATA('order_changes') AS CALL shop.run();
CREATE TASK shop.cleanup WAREHOUSE = wh AFTER shop.nightly AS DELETE FROM shop.audit WHERE id < 10;
