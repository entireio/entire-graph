-- The quoted name is one schema whose name holds a dot.
CREATE FUNCTION hr.dot() RETURNS int AS
BEGIN
  RETURN 1;
END;
GO
CREATE FUNCTION [hr.eu].dot() RETURNS int AS
BEGIN
  RETURN 2;
END;
GO
CREATE FUNCTION hr.lone() RETURNS int AS
BEGIN
  RETURN 3;
END;
GO
CREATE FUNCTION hr.run_dot() RETURNS int AS
BEGIN
  RETURN [hr.eu].dot();
END;
GO
CREATE FUNCTION hr.run_lone() RETURNS int AS
BEGIN
  RETURN [hr.eu].lone();
END;
GO
