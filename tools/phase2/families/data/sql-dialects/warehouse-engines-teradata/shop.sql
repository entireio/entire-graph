.LOGON tdpid/user,password;
.SET WIDTH 200
* A comment of BTEQ, and it's not SQL.
DATABASE shop;

CREATE MULTISET TABLE shop.orders, NO FALLBACK, NO BEFORE JOURNAL, CHECKSUM = DEFAULT (
  id INTEGER NOT NULL,
  note VARCHAR(50) CHARACTER SET UNICODE NOT CASESPECIFIC COMPRESS ('a', 'b'),
  total DECIMAL(10, 2) FORMAT '---9.99' TITLE 'Gross',
  placed DATE
) UNIQUE PRIMARY INDEX (id)
PARTITION BY RANGE_N(placed BETWEEN DATE '2020-01-01' AND DATE '2030-12-31' EACH INTERVAL '1' MONTH);
.IF ERRORCODE <> 0 THEN .QUIT 1

CREATE SET TABLE shop.audit AS shop.orders WITH NO DATA;
CREATE VOLATILE TABLE large AS (
  SEL id, total FROM shop.orders WHERE total > 100
) WITH DATA PRIMARY INDEX (id) ON COMMIT PRESERVE ROWS;

REPLACE VIEW shop.latest AS
LOCKING ROW FOR ACCESS
SELECT id, total (FORMAT '99.9') FROM shop.orders
QUALIFY ROW_NUMBER() OVER (PARTITION BY id ORDER BY placed DESC) = 1;

REPLACE VIEW shop.short AS LOCKING TABLE SHOP.ORDERS FOR ACCESS
SEL o.id FROM "shop"."orders" o, shop.audit a WHERE o.id = a.id;

REPLACE MACRO shop.one_order (wanted INTEGER, least DECIMAL(10, 2) DEFAULT 0) AS (
  SELECT id, total FROM shop.orders WHERE id = :wanted;
  INS INTO shop.audit (id) VALUES (:wanted);
);

REPLACE FUNCTION shop.doubled (x DECIMAL(10, 2)) RETURNS DECIMAL(10, 2)
LANGUAGE SQL CONTAINS SQL DETERMINISTIC SQL SECURITY DEFINER COLLATION INVOKER INLINE TYPE 1
RETURN x * 2;

REPLACE PROCEDURE shop.helper (IN a INTEGER, OUT n INTEGER)
BEGIN
  DECLARE EXIT HANDLER FOR SQLEXCEPTION
  BEGIN
    SET n = -1;
  END;
  SELECT COUNT(*) INTO :n FROM shop.orders WHERE id = :a;
  IF n = 0 THEN
    DELETE shop.audit ALL;
  END IF;
END;

REPLACE PROCEDURE shop.run (IN a INTEGER)
BEGIN
  DECLARE n INTEGER;
  CALL shop.helper(a, n);
  SET n = shop.doubled(n);
END;

CREATE TRIGGER shop.orders_audit ENABLED AFTER INSERT ON shop.orders
REFERENCING NEW AS n
FOR EACH ROW
(
  INSERT INTO shop.audit (n.id, n.note, n.total, n.placed);
);

BT;
UPDATE a FROM shop.audit a, shop.orders o SET total = o.total WHERE a.id = o.id;
ET;
EXEC shop.one_order (1, 2);
CALL shop.run(1);
COLLECT STATISTICS COLUMN (id) ON shop.orders;
.LOGOFF
.QUIT
