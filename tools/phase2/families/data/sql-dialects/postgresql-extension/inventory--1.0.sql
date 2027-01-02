/* inventory--1.0.sql */

-- complain if script is sourced in psql, rather than via CREATE EXTENSION
\echo Use "CREATE EXTENSION inventory" to load this file. \quit

CREATE TABLE @extschema@.items (id int PRIMARY KEY, label text);
SELECT pg_catalog.pg_extension_config_dump('@extschema@.items', '');

CREATE FUNCTION @extschema@.item_count() RETURNS bigint
LANGUAGE plpgsql SET search_path TO @extschema@, pg_temp AS $$
BEGIN
  RETURN (SELECT count(*) FROM @extschema@.items);
END $$;

CREATE FUNCTION @extschema@.has_items() RETURNS bool
LANGUAGE sql AS $$ SELECT @extschema@.item_count() > 0 $$;

CREATE VIEW @extschema@.labels AS SELECT label FROM @extschema@.items;
REVOKE ALL ON FUNCTION @extschema@.item_count() FROM PUBLIC;
