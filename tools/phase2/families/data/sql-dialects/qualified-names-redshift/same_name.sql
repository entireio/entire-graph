-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS integer STABLE AS $$ SELECT 2 $$ LANGUAGE sql;
CREATE FUNCTION hr.sync() RETURNS integer STABLE AS $$ SELECT other.sync() $$ LANGUAGE sql;
