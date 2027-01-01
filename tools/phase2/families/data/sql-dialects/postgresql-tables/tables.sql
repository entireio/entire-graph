-- Every form of CREATE TABLE, and the clauses around its columns.
CREATE SCHEMA app;
CREATE TYPE app.point3 AS (x float8, y float8, z float8);
CREATE TABLE app.customers (
  id bigint GENERATED ALWAYS AS IDENTITY (START WITH 10) PRIMARY KEY,
  name varchar(80) COLLATE "C" NOT NULL CHECK (name <> ''),
  tags text[] DEFAULT '{}'::text[],
  full_name text GENERATED ALWAYS AS (upper(name) || ')') STORED,
  CONSTRAINT named UNIQUE NULLS NOT DISTINCT (name) INCLUDE (tags) DEFERRABLE INITIALLY DEFERRED
) WITH (fillfactor = 70);
CREATE UNLOGGED TABLE IF NOT EXISTS scratch (id int);
CREATE TABLE app.orders (
  id int PRIMARY KEY,
  customer_id bigint REFERENCES app.customers ON DELETE SET NULL (customer_id),
  during tstzrange,
  EXCLUDE USING gist (during WITH &&) WHERE (during IS NOT NULL)
);
CREATE TABLE "Odd ""Name" ("select" int, LIKE app.customers INCLUDING ALL);
CREATE TABLE readings (at timestamptz NOT NULL, v numeric(10, 2)) PARTITION BY RANGE (at);
CREATE TABLE readings_2024 PARTITION OF readings FOR VALUES FROM ('2024-01-01') TO ('2025-01-01');
CREATE TABLE readings_rest PARTITION OF readings (v DEFAULT 0) DEFAULT PARTITION BY HASH (v);
CREATE TABLE readings_new (LIKE readings);
ALTER TABLE readings ATTACH PARTITION readings_new FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');
CREATE TABLE points OF app.point3 (x NOT NULL);
CREATE TABLE vip (level int) INHERITS (app.customers);
CREATE TABLE copied (id, total) WITH (fillfactor = 90) AS SELECT id, 1 FROM app.orders WITH NO DATA;
SELECT id INTO picked FROM app.orders;
CREATE TABLE empty ();
CREATE FOREIGN DATA WRAPPER nowhere;
CREATE SERVER remote FOREIGN DATA WRAPPER nowhere OPTIONS (host 'a;b');
CREATE FOREIGN TABLE far (id int OPTIONS (column_name 'x')) SERVER remote OPTIONS (table_name 't');
CREATE TABLE notes (order_id int);
ALTER TABLE ONLY notes ADD CONSTRAINT notes_order FOREIGN KEY (order_id) REFERENCES app.orders (id) NOT VALID;
CREATE INDEX CONCURRENTLY IF NOT EXISTS orders_open ON app.orders USING btree ((id + 1) DESC NULLS LAST) WHERE id > 0;
DO $$
BEGIN
  IF true THEN
    CREATE TABLE made_in_block (id int);
  END IF;
  EXECUTE 'CREATE TABLE dynamic (id int)';
END
$$;
CREATE SCHEMA nested
  CREATE TABLE inner_table (id int)
  CREATE VIEW inner_view AS SELECT id FROM inner_table;
