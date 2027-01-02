-- Schema objects without a symbol, and the functions they run.
CREATE DOMAIN positive AS int CHECK (VALUE > 0);
CREATE TYPE mood AS ENUM ('sad', 'ok; fine');
CREATE TYPE span AS RANGE (subtype = float8, subtype_diff = float8mi);
CREATE SEQUENCE numbers AS bigint INCREMENT BY 2 OWNED BY NONE;
CREATE COLLATION plain FROM "C";
CREATE FUNCTION near(a int, b int) RETURNS bool LANGUAGE sql IMMUTABLE AS $$ SELECT abs(a - b) < 3 $$;
CREATE FUNCTION mood_to_int(m mood) RETURNS int LANGUAGE sql IMMUTABLE AS $$ SELECT 1 $$;
CREATE OPERATOR ~~~ (FUNCTION = near, LEFTARG = int, RIGHTARG = int, COMMUTATOR = ~~~);
CREATE CAST (mood AS int) WITH FUNCTION mood_to_int(mood) AS ASSIGNMENT;
CREATE OPERATOR FAMILY near_ops USING btree;
CREATE TEXT SEARCH CONFIGURATION plain_words (COPY = simple);
CREATE TABLE stock (id int, qty positive, at mood);
CREATE STATISTICS stock_stats (dependencies) ON id, qty FROM stock;
CREATE PUBLICATION stock_changes FOR TABLE stock WHERE (id > 0) WITH (publish = 'insert');
CREATE ROLE clerk NOLOGIN;
GRANT SELECT (id), UPDATE (qty) ON stock TO clerk WITH GRANT OPTION;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO clerk;
SELECT 1 OPERATOR(public.~~~) 2, JSON_OBJECT('a': 1), U&'d\0061t' FROM stock;
MERGE INTO stock s USING (VALUES (1, 2)) v(id, qty) ON s.id = v.id
  WHEN MATCHED AND v.qty > 0 THEN UPDATE SET qty = v.qty WHEN NOT MATCHED THEN INSERT (id) VALUES (v.id);
EXPLAIN (ANALYZE, COSTS off) SELECT * FROM stock ORDER BY id FETCH FIRST 1 ROW WITH TIES;
