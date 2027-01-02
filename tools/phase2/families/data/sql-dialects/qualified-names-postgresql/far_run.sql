-- The definitions are in other files.
CREATE FUNCTION other.run_far() RETURNS integer LANGUAGE sql AS $$ SELECT hr.far() $$;
