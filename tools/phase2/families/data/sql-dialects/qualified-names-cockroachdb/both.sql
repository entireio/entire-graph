-- Both schemas define fn. The order must not matter.
CREATE FUNCTION hr.fn() RETURNS INT LANGUAGE SQL AS $$ SELECT 1 $$;
CREATE FUNCTION other.fn() RETURNS INT LANGUAGE SQL AS $$ SELECT 2 $$;
CREATE FUNCTION hr.run_hr() RETURNS INT LANGUAGE SQL AS $$ SELECT hr.fn() $$;
CREATE FUNCTION hr.run_other() RETURNS INT LANGUAGE SQL AS $$ SELECT other.fn() $$;
