-- The caller and the callee differ only in their schema.
CREATE FUNCTION other.sync() RETURNS int AS
BEGIN
  RETURN 2;
END;
GO
CREATE FUNCTION hr.sync() RETURNS int AS
BEGIN
  RETURN other.sync();
END;
GO
