-- Both schemas define fn. The order must not matter.
CREATE FUNCTION hr.fn() RETURNS INT AS $$ 1 $$;
CREATE FUNCTION other.fn() RETURNS INT AS $$ 2 $$;
CREATE FUNCTION hr.run_hr() RETURNS INT AS $$ hr.fn() $$;
CREATE FUNCTION hr.run_other() RETURNS INT AS $$ other.fn() $$;
