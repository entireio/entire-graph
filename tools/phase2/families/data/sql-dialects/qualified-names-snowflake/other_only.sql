-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() RETURNS INT AS $$ 1 $$;
CREATE FUNCTION other.run_solo() RETURNS INT AS $$ hr.solo() $$;
