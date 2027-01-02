-- The definitions are in other files.
CREATE FUNCTION other.run_far() RETURNS int AS
BEGIN
  RETURN hr.far();
END;
GO
