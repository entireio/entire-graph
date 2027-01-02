-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS integer LANGUAGE sql AS $$ SELECT 2 $$;
CREATE FUNCTION hr.sync() RETURNS integer LANGUAGE sql AS $$ SELECT other.sync() $$;
