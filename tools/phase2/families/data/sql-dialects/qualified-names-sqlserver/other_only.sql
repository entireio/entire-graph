-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() RETURNS int AS
BEGIN
  RETURN 1;
END;
GO
CREATE FUNCTION other.run_solo() RETURNS int AS
BEGIN
  RETURN hr.solo();
END;
GO
