-- Routine headers and bodies, and every way one routine can run another.
CREATE TABLE orders (id int PRIMARY KEY, total numeric);
CREATE TABLE audit_log (order_id int, note text);

CREATE FUNCTION bump(n int) RETURNS int LANGUAGE sql IMMUTABLE PARALLEL SAFE AS 'SELECT n + 1';
CREATE FUNCTION quoted(n int) RETURNS text LANGUAGE sql AS 'SELECT ''bump(1);'' || bump(n)';
CREATE FUNCTION escaped() RETURNS int LANGUAGE sql AS E'SELECT bump(1)\n -- \'note\'';

-- A literal in $$ inside a body in $f$ does not end the body.
CREATE OR REPLACE FUNCTION note(order_id int, VARIADIC words text[] DEFAULT ARRAY['a;b'])
RETURNS void AS $f$
DECLARE
  q text := $$SELECT decoy() FROM orders$$;
BEGIN
  INSERT INTO audit_log (order_id, note) VALUES (note.order_id, 'decoy()');
  PERFORM bump(1);
END;
$f$ LANGUAGE plpgsql SECURITY DEFINER SET search_path = public;

CREATE FUNCTION decoy() RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;

CREATE FUNCTION first_order() RETURNS SETOF orders LANGUAGE plpgsql STABLE ROWS 1 AS $body$
DECLARE
  r orders%ROWTYPE;
BEGIN
  FOR r IN SELECT * FROM orders ORDER BY id LOOP
    IF EXISTS (SELECT 1 FROM audit_log a WHERE a.order_id = r.id) THEN
      RETURN NEXT r;
    END IF;
  END LOOP;
  EXECUTE 'DELETE FROM orders WHERE decoy() = 2';
END
$body$;

CREATE FUNCTION standard(n int) RETURNS int RETURN bump(n) * 2;

CREATE PROCEDURE settle(IN n int)
BEGIN ATOMIC
  SELECT CASE WHEN n > 0 THEN bump(n) ELSE standard(n) END;
  UPDATE orders SET total = 0 WHERE id = 1;
END;

CREATE PROCEDURE run_all(n int) LANGUAGE plpgsql AS $$
BEGIN
  CALL public.settle(n);
  COMMIT;
END $$;

CREATE FUNCTION external_body() RETURNS cstring LANGUAGE internal STRICT AS 'cstring_out';
CREATE FUNCTION add_step(state int, value int) RETURNS int LANGUAGE sql AS $$ SELECT state + value $$;
CREATE AGGREGATE add_all(int) (SFUNC = add_step, STYPE = int, INITCOND = '0');
CREATE FUNCTION report() RETURNS bigint LANGUAGE sql AS $$ SELECT add_all(id) FROM orders $$;
CREATE FUNCTION after_all() RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;

ALTER FUNCTION bump(int) COST 5;
COMMENT ON FUNCTION bump(int) IS 'Adds one; see bump()';
GRANT EXECUTE ON FUNCTION bump(int) TO PUBLIC;
DROP FUNCTION IF EXISTS after_all(int);
