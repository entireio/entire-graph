-- Both schemas define fn. The order must not matter.
CREATE FUNCTION hr.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 1 $$;
CREATE FUNCTION other.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 2 $$;
CREATE FUNCTION hr.run_hr() RETURNS integer LANGUAGE sql AS $$ SELECT hr.fn() $$;
CREATE FUNCTION hr.run_other() RETURNS integer LANGUAGE sql AS $$ SELECT other.fn() $$;
