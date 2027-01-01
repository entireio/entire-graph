-- EXEC takes no argument list. A fourth part names a linked server.
CREATE PROCEDURE hr.step AS
BEGIN
  SELECT 1 AS x;
END;
GO
CREATE PROCEDURE other.step AS
BEGIN
  SELECT 2 AS x;
END;
GO
CREATE PROCEDURE hr.run_step AS
BEGIN
  EXEC other.step;
END;
GO
CREATE PROCEDURE hr.run_linked AS
BEGIN
  EXEC far_server.acme.hr.step;
END;
GO
