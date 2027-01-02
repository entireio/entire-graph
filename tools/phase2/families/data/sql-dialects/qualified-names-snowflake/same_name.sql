-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS INT AS $$ 2 $$;
CREATE FUNCTION hr.sync() RETURNS INT AS $$ other.sync() $$;
