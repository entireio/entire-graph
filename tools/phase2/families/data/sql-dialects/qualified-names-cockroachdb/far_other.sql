-- Each definition of far has its own file.
CREATE FUNCTION other.far() RETURNS INT LANGUAGE SQL AS $$ SELECT 2 $$;
