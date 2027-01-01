-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS INT DETERMINISTIC RETURN 2;
CREATE FUNCTION hr.sync() RETURNS INT DETERMINISTIC RETURN other.sync();
