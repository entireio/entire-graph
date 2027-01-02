-- A bare call means the routine of its own package.
CREATE OR REPLACE PACKAGE BODY hr.util AS
  PROCEDURE note IS BEGIN NULL; END note;
  PROCEDURE run IS BEGIN note(); END run;
END util;
/
CREATE OR REPLACE PACKAGE BODY other.util AS
  PROCEDURE note IS BEGIN NULL; END note;
  PROCEDURE run IS BEGIN note(); END run;
END util;
/
