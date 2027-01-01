-- The quoted name is one schema whose name holds a dot.
CREATE FUNCTION hr.dot() RETURNS integer LANGUAGE sql AS $$ SELECT 1 $$;
CREATE FUNCTION "hr.eu".dot() RETURNS integer LANGUAGE sql AS $$ SELECT 2 $$;
CREATE FUNCTION hr.lone() RETURNS integer LANGUAGE sql AS $$ SELECT 3 $$;
CREATE FUNCTION hr.run_dot() RETURNS integer LANGUAGE sql AS $$ SELECT "hr.eu".dot() $$;
CREATE FUNCTION hr.run_lone() RETURNS integer LANGUAGE sql AS $$ SELECT "hr.eu".lone() $$;
