REM Installs the schema. It's run by the owner.
SET SERVEROUTPUT ON SIZE UNLIMITED
SET DEFINE ON
WHENEVER SQLERROR EXIT SQL.SQLCODE
DEFINE owner = shop
COLUMN now NEW_VALUE stamp
PROMPT Installing for &owner, don't interrupt
SPOOL install.log
@@tables.sql
@other/grants &owner

CREATE TABLE &owner..settings (name VARCHAR2(30), val VARCHAR2(4000 CHAR));

CREATE OR REPLACE PROCEDURE refresh_settings IS
BEGIN
  UPDATE settings SET val = NULL;
END;
/
SHOW ERRORS

DECLARE
  n PLS_INTEGER;
  PROCEDURE ignored IS BEGIN NULL; END;
BEGIN
  SELECT COUNT(*) INTO n FROM settings;
  IF n = 0 THEN
    refresh_settings;
  END IF;
  ignored;
END;
/

EXEC refresh_settings
EXECUTE refresh_settings();
ACCEPT answer PROMPT 'Continue? '
SELECT COUNT(*) FROM settings
/
COMMIT;
SPOOL OFF
EXIT
