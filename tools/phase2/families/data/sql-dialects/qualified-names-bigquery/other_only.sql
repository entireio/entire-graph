-- Only the other schema defines solo. The call names hr.
CREATE FUNCTION other.solo() AS (1);
CREATE FUNCTION other.run_solo() AS (hr.solo());
