-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() RETURNS integer LANGUAGE sql AS $$ SELECT 1 $$;
CREATE FUNCTION other.run_solo() RETURNS integer LANGUAGE sql AS $$ SELECT hr.solo() $$;
