-- Each definition of far has its own file.
CREATE FUNCTION hr.far() RETURNS integer STABLE AS $$ SELECT 1 $$ LANGUAGE sql;
