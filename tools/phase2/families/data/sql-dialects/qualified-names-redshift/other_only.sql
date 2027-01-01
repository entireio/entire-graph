-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() RETURNS integer STABLE AS $$ SELECT 1 $$ LANGUAGE sql;
CREATE FUNCTION other.run_solo() RETURNS integer STABLE AS $$ SELECT hr.solo() $$ LANGUAGE sql;
