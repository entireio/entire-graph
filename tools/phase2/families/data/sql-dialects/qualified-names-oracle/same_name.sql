-- The caller and the callee differ only in their schema.
CREATE OR REPLACE FUNCTION other.sync RETURN NUMBER IS
BEGIN
  RETURN 2;
END;
/
CREATE OR REPLACE FUNCTION hr.sync RETURN NUMBER IS
BEGIN
  RETURN other.sync();
END;
/
