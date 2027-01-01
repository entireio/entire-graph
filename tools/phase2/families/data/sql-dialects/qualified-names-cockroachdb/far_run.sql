-- The definitions are in other files.
CREATE FUNCTION other.run_far() RETURNS INT LANGUAGE SQL AS $$ SELECT hr.far() $$;
