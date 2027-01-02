-- dbo is the default schema, and a third part names the database.
CREATE FUNCTION std() RETURNS int AS
BEGIN
  RETURN 1;
END;
GO
CREATE FUNCTION dbo.run_std() RETURNS int AS
BEGIN
  RETURN dbo.std();
END;
GO
CREATE FUNCTION dbo.near() RETURNS int AS
BEGIN
  RETURN 1;
END;
GO
CREATE FUNCTION hr.run_near() RETURNS int AS
BEGIN
  RETURN acme.dbo.near();
END;
GO
