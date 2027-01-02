-- Each definition of far has its own file.
CREATE FUNCTION other.far() RETURNS integer LANGUAGE sql AS $$ SELECT 2 $$;
