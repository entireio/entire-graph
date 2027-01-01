-- Local declarations, overloads, a nested routine, a forward declaration,
-- a cursor and an initialization block.
CREATE TABLE orders (id NUMBER PRIMARY KEY, total NUMBER NOT NULL);
CREATE TABLE audit_log (id NUMBER, note VARCHAR2(100));

CREATE OR REPLACE EDITIONABLE PACKAGE shop AUTHID CURRENT_USER AS
  TYPE id_list IS TABLE OF orders.id%TYPE INDEX BY PLS_INTEGER;
  late EXCEPTION;
  PRAGMA EXCEPTION_INIT(late, -20001);
  PROCEDURE log_note(p_note VARCHAR2);
  PROCEDURE log_note(p_id NUMBER, p_note VARCHAR2 DEFAULT 'none');
  FUNCTION total(p_id orders.id%TYPE) RETURN NUMBER;
  PROCEDURE close_all(p_ids IN id_list);
END shop;
/
CREATE OR REPLACE EDITIONABLE PACKAGE BODY shop AS
  started DATE;
  PROCEDURE reset_state;

  PROCEDURE log_note(p_note VARCHAR2) IS
    PRAGMA AUTONOMOUS_TRANSACTION;
  BEGIN
    INSERT INTO audit_log (id, note) VALUES (1, p_note);
    COMMIT;
  END log_note;

  PROCEDURE log_note(p_id NUMBER, p_note VARCHAR2 DEFAULT 'none') IS
  BEGIN
    INSERT INTO audit_log VALUES (p_id, p_note);
  END;

  FUNCTION total(p_id orders.id%TYPE) RETURN NUMBER IS
    CURSOR c (wanted NUMBER) IS SELECT total FROM orders WHERE id = wanted;
    result NUMBER := 0;
  BEGIN
    FOR r IN c(p_id) LOOP
      result := result + CASE WHEN r.total > 0 THEN r.total ELSE 0 END;
    END LOOP;
    IF result IS NULL THEN
      RAISE late;
    END IF;
    RETURN result;
  EXCEPTION
    WHEN late THEN
      reset_state;
      RETURN 0;
  END total;

  PROCEDURE close_all(p_ids IN id_list) IS
    PROCEDURE one(p_id NUMBER) IS
      old_total NUMBER;
    BEGIN
      old_total := total(p_id);
      DELETE FROM orders WHERE id = p_id;
    END one;
  BEGIN
    FORALL i IN 1 .. p_ids.COUNT
      UPDATE orders SET total = 0 WHERE id = p_ids(i);
    <<each_order>>
    FOR i IN 1 .. p_ids.COUNT LOOP
      one(p_ids(i));
    END LOOP each_order;
  END close_all;

  PROCEDURE reset_state IS
  BEGIN
    started := SYSDATE;
  END reset_state;
BEGIN
  started := SYSDATE;
END shop;
/
