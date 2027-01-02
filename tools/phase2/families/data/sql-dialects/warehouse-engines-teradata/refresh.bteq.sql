REPLACE MACRO refresh_audit AS (
  DEL FROM audit_log;
);
CREATE TABLE audit_log (id INTEGER) PRIMARY INDEX (id);
EXEC refresh_audit;
