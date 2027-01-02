-- Only the other schema defines solo. The call names hr.
CREATE OR REPLACE FUNCTION other.solo RETURN NUMBER IS
BEGIN
  RETURN 1;
END;
/
CREATE OR REPLACE FUNCTION other.run_solo RETURN NUMBER IS
BEGIN
  RETURN hr.solo();
END;
/
