-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS integer RETURN 2;
CREATE FUNCTION hr.sync() RETURNS integer RETURN other.sync();
