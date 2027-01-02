-- Delta tables, a SQL function and a nested type. Spark reads the same syntax.
CREATE TABLE IF NOT EXISTS orders (id BIGINT, items ARRAY<STRUCT<sku: STRING, price: DOUBLE>>) USING DELTA PARTITIONED BY (id);

CREATE OR REPLACE FUNCTION doubled(x DOUBLE) RETURNS DOUBLE RETURN x * 2;

CREATE OR REPLACE VIEW order_items AS
SELECT id, doubled(item.price) AS price
FROM orders LATERAL VIEW explode(items) exploded AS item;

OPTIMIZE orders;
