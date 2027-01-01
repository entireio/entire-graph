-- Only the other schema defines solo. The call names hr.
CREATE MACRO other.solo() AS 1;
CREATE MACRO other.run_solo() AS hr.solo();
