-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() AS (2);
CREATE FUNCTION hr.sync() AS (other.sync());
