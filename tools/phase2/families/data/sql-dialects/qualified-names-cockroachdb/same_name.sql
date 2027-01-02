-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS INT LANGUAGE SQL AS $$ SELECT 2 $$;
CREATE FUNCTION hr.sync() RETURNS INT LANGUAGE SQL AS $$ SELECT other.sync() $$;
