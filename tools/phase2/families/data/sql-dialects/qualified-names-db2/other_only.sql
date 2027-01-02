-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() RETURNS INTEGER LANGUAGE SQL RETURN 1;
CREATE FUNCTION other.run_solo() RETURNS INTEGER LANGUAGE SQL RETURN hr.solo();
