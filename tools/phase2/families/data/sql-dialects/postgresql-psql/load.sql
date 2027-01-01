-- What psql reads itself: commands, variables and the rows after COPY.
\set ON_ERROR_STOP on
\set tbl measured
\set schema_name lab
\set limit 10
\pset format unaligned
\echo 'It''s "fine" to quote; here' \\ CREATE SCHEMA :schema_name;
CREATE TABLE places (id int, name text);
CREATE TABLE :"schema_name".sites (id int PRIMARY KEY, name text DEFAULT :'tbl');
CREATE TABLE :tbl (id int);
COPY places (id, name) FROM stdin;
1	it's; CREATE TABLE not_a_table (
2	"half quoted
\.
\copy places from stdin with (format csv)
3,isn't
\.
SELECT count(*) > 0 AS n FROM places \gset
\if :n
CREATE VIEW few AS SELECT id FROM places ORDER BY id LIMIT :limit;
\else
\echo none
\endif
SELECT format('CREATE TABLE gen_%s (id int)', id) FROM places \gexec
SELECT (ARRAY[1,2,3])[1:2], 'a:b'::text, :limit::int;
CREATE FUNCTION size_of() RETURNS bigint LANGUAGE sql AS $$ SELECT count(*) FROM places $$;
SELECT 1 \; SELECT 2;
SELECT size_of() \g /dev/null
CREATE TABLE after_all (id int);
