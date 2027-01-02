-- Families, inline and hash-sharded indexes, index hints, routines, a trigger.
CREATE SCHEMA shop;
CREATE TYPE shop.mood AS ENUM ('happy', 'sad');

CREATE TABLE shop.buyers (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  name STRING(50) NOT NULL,
  UNIQUE INDEX by_name (name) STORING (id)
);

CREATE TABLE defaultdb.shop.orders (
  id INT8 NOT NULL,
  buyer UUID NOT NULL REFERENCES shop.buyers (id) ON DELETE CASCADE,
  total DECIMAL(10, 2) NOT NULL CREATE FAMILY money,
  note STRING NULL,
  twice DECIMAL AS (total * 2) STORED,
  seen TIMESTAMPTZ DEFAULT now() ON UPDATE now(),
  PRIMARY KEY (id) USING HASH WITH (bucket_count = 8),
  INDEX by_total (total DESC) STORING (note),
  INVERTED INDEX by_note (note gin_trgm_ops),
  FAMILY main (id, buyer, note, seen),
  CHECK (total >= 0)
) WITH (ttl_expiration_expression = '(seen + ''30 days'')', ttl_job_cron = '@daily');

CREATE TABLE shop.audit (id INT8, total DECIMAL);
CREATE INDEX by_hash ON shop.audit (id) USING HASH WITH (bucket_count = 4);

CREATE VIEW shop.totals AS
SELECT b.name, sum(o.total) AS total
FROM shop.orders@by_total AS o INNER HASH JOIN shop.buyers@{FORCE_INDEX=by_name} AS b ON o.buyer = b.id
GROUP BY b.name;
CREATE MATERIALIZED VIEW shop.large AS SELECT id FROM shop.orders WHERE total > 100:::DECIMAL;

CREATE FUNCTION shop.order_total(wanted INT8) RETURNS DECIMAL LANGUAGE SQL AS $$
  SELECT total FROM shop.orders WHERE id = wanted;
$$;
CREATE PROCEDURE shop.record(wanted INT8) LANGUAGE PLpgSQL AS $$
BEGIN
  INSERT INTO shop.audit VALUES (wanted, shop.order_total(wanted));
END;
$$;
CREATE FUNCTION shop.on_order() RETURNS TRIGGER LANGUAGE PLpgSQL AS $$
BEGIN
  INSERT INTO shop.audit VALUES ((NEW).id, (NEW).total);
  RETURN NEW;
END;
$$;
CREATE TRIGGER orders_audit AFTER INSERT OR UPDATE ON shop.orders FOR EACH ROW EXECUTE FUNCTION shop.on_order();

UPSERT INTO shop.audit (id, total) VALUES (1, 2);
CALL shop.record(1);
SELECT * FROM shop.audit AS OF SYSTEM TIME '-1ms';
