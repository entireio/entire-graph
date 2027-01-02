-- Macros, FROM-first queries, star modifiers and a file as a table.
CREATE OR REPLACE TABLE orders AS SELECT * FROM 'orders.parquet';
CREATE MACRO doubled(x) AS x * 2;
CREATE MACRO large_orders(least) AS TABLE SELECT * FROM orders WHERE total > least;
CREATE VIEW order_totals AS SELECT * EXCLUDE (total), doubled(total) AS total FROM orders;
FROM orders;
