-- Only the second definition is in schema "hr.eu".
CREATE FUNCTION hr.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 1; $$;
CREATE FUNCTION "hr.eu".fn() RETURNS integer LANGUAGE sql AS $$ SELECT 2; $$;
CREATE FUNCTION run() RETURNS integer LANGUAGE sql AS $$ SELECT "hr.eu".fn(); $$;
