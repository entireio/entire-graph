-- The clause replaces the search path of the routine.
CREATE FUNCTION hr.path_fn() RETURNS integer LANGUAGE sql AS $$ SELECT 1 $$;
CREATE FUNCTION other.path_fn() RETURNS integer LANGUAGE sql AS $$ SELECT 2 $$;
CREATE FUNCTION hr.run_path() RETURNS integer LANGUAGE sql SET search_path = other AS $$ SELECT path_fn() $$;
