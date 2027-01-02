-- PL/SQL calls a procedure by its name alone.
CREATE PROCEDURE hr.step AS
BEGIN
  NULL;
END;
/
CREATE PROCEDURE other.step AS
BEGIN
  NULL;
END;
/
CREATE PROCEDURE hr.run_step AS
BEGIN
  other.step;
END;
/
