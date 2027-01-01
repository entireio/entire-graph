-- Column families, an inline index and a hash-sharded index.
CREATE TABLE orders (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  total DECIMAL NOT NULL,
  note STRING,
  INDEX by_total (total) STORING (note),
  FAMILY main (id, total, note)
);

CREATE INDEX by_hash ON orders (total) USING HASH;

CREATE FUNCTION order_total(wanted UUID) RETURNS DECIMAL LANGUAGE SQL AS $$
  SELECT total FROM orders WHERE id = wanted;
$$;

UPSERT INTO orders (total) VALUES (1);
