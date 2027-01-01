-- Both schemas define fn. The order must not matter.
CREATE FUNCTION hr.fn() RETURNS integer STABLE AS $$ SELECT 1 $$ LANGUAGE sql;
CREATE FUNCTION other.fn() RETURNS integer STABLE AS $$ SELECT 2 $$ LANGUAGE sql;
CREATE FUNCTION hr.run_hr() RETURNS integer STABLE AS $$ SELECT hr.fn() $$ LANGUAGE sql;
CREATE FUNCTION hr.run_other() RETURNS integer STABLE AS $$ SELECT other.fn() $$ LANGUAGE sql;
