-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() RETURNS INT LANGUAGE SQL AS $$ SELECT 1 $$;
CREATE FUNCTION other.run_solo() RETURNS INT LANGUAGE SQL AS $$ SELECT hr.solo() $$;
