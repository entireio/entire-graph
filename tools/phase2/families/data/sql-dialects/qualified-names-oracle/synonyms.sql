-- A public synonym names the other schema.
CREATE OR REPLACE FUNCTION other.remote_fn RETURN NUMBER IS
BEGIN
  RETURN 2;
END;
/
CREATE PUBLIC SYNONYM far_fn FOR other.remote_fn;
CREATE OR REPLACE FUNCTION hr.run_synonym RETURN NUMBER IS
BEGIN
  RETURN far_fn();
END;
/
