-- The quoted name is one schema whose name holds a dot.
CREATE FUNCTION hr.dot() RETURNS INT LANGUAGE SQL AS $$ SELECT 1 $$;
CREATE FUNCTION "hr.eu".dot() RETURNS INT LANGUAGE SQL AS $$ SELECT 2 $$;
CREATE FUNCTION hr.lone() RETURNS INT LANGUAGE SQL AS $$ SELECT 3 $$;
CREATE FUNCTION hr.run_dot() RETURNS INT LANGUAGE SQL AS $$ SELECT "hr.eu".dot() $$;
CREATE FUNCTION hr.run_lone() RETURNS INT LANGUAGE SQL AS $$ SELECT "hr.eu".lone() $$;
