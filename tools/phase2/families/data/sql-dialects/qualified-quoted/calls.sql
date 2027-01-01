-- "hr.eu" is one segment. It is not schema hr.
CREATE FUNCTION hr.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 1; $$;
CREATE FUNCTION run() RETURNS integer LANGUAGE sql AS $$ SELECT "hr.eu".fn(); $$;
