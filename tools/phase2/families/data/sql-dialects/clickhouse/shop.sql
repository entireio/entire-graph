-- A table engine, a materialized view with a target and a lambda function.
CREATE TABLE orders (id UInt64, total Decimal(10, 2)) ENGINE = MergeTree ORDER BY id;
CREATE TABLE totals (id UInt64, total Decimal(38, 2)) ENGINE = SummingMergeTree ORDER BY id;

CREATE MATERIALIZED VIEW order_totals TO totals AS
SELECT id, sum(total) AS total FROM orders GROUP BY id;

CREATE FUNCTION doubled AS (x) -> x * 2;
