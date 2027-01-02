-- A stream, a task, semi-structured paths and a Snowflake Scripting body.
CREATE OR REPLACE TABLE orders (id NUMBER AUTOINCREMENT, details VARIANT);
CREATE OR REPLACE STREAM order_changes ON TABLE orders;

CREATE OR REPLACE VIEW order_items AS
SELECT o.id, item.value:sku::STRING AS sku
FROM orders o, LATERAL FLATTEN(input => o.details:items) item
QUALIFY ROW_NUMBER() OVER (PARTITION BY o.id ORDER BY sku) = 1;

CREATE OR REPLACE PROCEDURE helper(a NUMBER) RETURNS VARCHAR LANGUAGE SQL AS
$$
BEGIN
  DELETE FROM orders WHERE id = :a;
  RETURN 'done';
END;
$$;

CREATE OR REPLACE TASK cleanup SCHEDULE = '60 MINUTE' AS CALL helper(1);
