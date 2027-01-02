-- Run with db2 -td@ -f inferred.db2.sql, so the file does not name its terminator.
CREATE TABLE notes (id INTEGER)@
CREATE PROCEDURE clear_notes ()
LANGUAGE SQL
BEGIN
  DELETE FROM notes;
END@
