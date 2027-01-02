-- Tables, views, both kinds of macro and a trigger (DuckDB 2.0).
.timer on
CREATE SCHEMA IF NOT EXISTS shop;
CREATE SEQUENCE shop.ids START 1;
CREATE TYPE shop.mood AS ENUM ('happy', 'it''s fine');

CREATE TABLE shop.buyers (id INTEGER PRIMARY KEY DEFAULT nextval('shop.ids'), name VARCHAR, tags VARCHAR[]);
CREATE OR REPLACE TABLE shop.orders (
  id INTEGER PRIMARY KEY,
  buyer INTEGER REFERENCES shop.buyers (id),
  total DECIMAL(10, 2) CHECK (total >= 0),
  twice AS (total * 2),
  extra STRUCT(a INTEGER, b MAP(VARCHAR, INTEGER))
);
CREATE TABLE raw AS SELECT * FROM 'orders.parquet';
CREATE TEMP TABLE first_orders AS FROM shop.orders LIMIT 10;
CREATE TABLE shop."Audit" (id INTEGER, total DECIMAL(10, 2));

CREATE MACRO doubled(x, factor := 2) AS x * factor;
CREATE MACRO top_total() AS (SELECT max(total) FROM shop.orders);
CREATE OR REPLACE MACRO large_orders(least) AS TABLE
  SELECT * FROM shop.orders WHERE total > least;

CREATE VIEW shop.totals AS
SELECT * EXCLUDE (extra), doubled(total) AS big, list_transform(tags, lambda t: upper(t)) AS loud
FROM shop.orders o ASOF JOIN SHOP.BUYERS b ON o.buyer >= b.id
QUALIFY row_number() OVER (PARTITION BY buyer ORDER BY total) = 1;
CREATE VIEW large AS SELECT buyer, sum(total) FROM large_orders(top_total()) GROUP BY ALL;

CREATE TRIGGER orders_audit AFTER INSERT ON shop.orders
REFERENCING NEW TABLE AS fresh
FOR EACH STATEMENT
  INSERT INTO shop.audit SELECT id, total FROM fresh;

CREATE UNIQUE INDEX by_buyer ON shop.orders (buyer);
INSERT OR IGNORE INTO shop.orders BY NAME SELECT 1 AS id, 2 AS total;
