-- The definitions are in other files.
CREATE OR REPLACE FUNCTION other.run_far RETURN NUMBER IS
BEGIN
  RETURN hr.far();
END;
/
