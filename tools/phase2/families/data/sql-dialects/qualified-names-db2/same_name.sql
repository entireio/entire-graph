-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS INTEGER LANGUAGE SQL RETURN 2;
CREATE FUNCTION hr.sync() RETURNS INTEGER LANGUAGE SQL RETURN other.sync();
