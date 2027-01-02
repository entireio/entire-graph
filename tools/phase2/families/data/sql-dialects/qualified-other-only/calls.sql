-- hr.fn is not defined here.
CREATE FUNCTION other.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 1; $$;
CREATE FUNCTION run() RETURNS integer LANGUAGE sql AS $$ SELECT hr.fn(); $$;
