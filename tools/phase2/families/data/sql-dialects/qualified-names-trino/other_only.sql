-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() RETURNS integer RETURN 1;
CREATE FUNCTION other.run_solo() RETURNS integer RETURN hr.solo();
