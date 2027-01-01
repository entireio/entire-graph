-- The quoted name is one schema whose name holds a dot.
CREATE FUNCTION hr.dot() RETURNS integer STABLE AS $$ SELECT 1 $$ LANGUAGE sql;
CREATE FUNCTION "hr.eu".dot() RETURNS integer STABLE AS $$ SELECT 2 $$ LANGUAGE sql;
CREATE FUNCTION hr.lone() RETURNS integer STABLE AS $$ SELECT 3 $$ LANGUAGE sql;
CREATE FUNCTION hr.run_dot() RETURNS integer STABLE AS $$ SELECT "hr.eu".dot() $$ LANGUAGE sql;
CREATE FUNCTION hr.run_lone() RETURNS integer STABLE AS $$ SELECT "hr.eu".lone() $$ LANGUAGE sql;
