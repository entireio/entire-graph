-- Both schemas define fn. The call names hr.
CREATE FUNCTION hr.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 1; $$;
CREATE FUNCTION other.fn() RETURNS integer LANGUAGE sql AS $$ SELECT 2; $$;
CREATE FUNCTION run() RETURNS integer LANGUAGE sql AS $$ SELECT hr.fn(); $$;
