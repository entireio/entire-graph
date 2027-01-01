-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() RETURNS INT RETURN 1;
CREATE FUNCTION other.run_solo() RETURNS INT RETURN hr.solo();
