-- The definitions are in other files.
CREATE FUNCTION other.run_far() RETURNS integer STABLE AS $$ SELECT hr.far() $$ LANGUAGE sql;
