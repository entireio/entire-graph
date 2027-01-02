-- Each definition of far has its own file.
CREATE FUNCTION other.far() RETURNS integer STABLE AS $$ SELECT 2 $$ LANGUAGE sql;
