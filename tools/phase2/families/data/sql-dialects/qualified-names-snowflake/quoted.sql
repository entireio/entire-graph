-- The quoted name is one schema whose name holds a dot.
CREATE FUNCTION hr.dot() RETURNS INT AS $$ 1 $$;
CREATE FUNCTION "hr.eu".dot() RETURNS INT AS $$ 2 $$;
CREATE FUNCTION hr.lone() RETURNS INT AS $$ 3 $$;
CREATE FUNCTION hr.run_dot() RETURNS INT AS $$ "hr.eu".dot() $$;
CREATE FUNCTION hr.run_lone() RETURNS INT AS $$ "hr.eu".lone() $$;
