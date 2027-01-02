-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS INT RETURN 2;
CREATE FUNCTION hr.sync() RETURNS INT RETURN other.sync();
