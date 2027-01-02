-- Both schemas define fn. The order must not matter.
CREATE FUNCTION hr.fn() RETURNS int AS
BEGIN
  RETURN 1;
END;
GO
CREATE FUNCTION other.fn() RETURNS int AS
BEGIN
  RETURN 2;
END;
GO
CREATE FUNCTION hr.run_hr() RETURNS int AS
BEGIN
  RETURN hr.fn();
END;
GO
CREATE FUNCTION hr.run_other() RETURNS int AS
BEGIN
  RETURN other.fn();
END;
GO
