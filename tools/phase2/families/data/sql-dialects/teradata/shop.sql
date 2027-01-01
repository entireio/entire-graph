-- Table options, a macro, REPLACE VIEW and QUALIFY.
CREATE MULTISET TABLE shop.orders, NO FALLBACK (id INTEGER, total DECIMAL(10, 2)) PRIMARY INDEX (id);

REPLACE VIEW shop.latest_orders AS
SELECT id, total FROM shop.orders
QUALIFY ROW_NUMBER() OVER (PARTITION BY id ORDER BY total DESC) = 1;

REPLACE MACRO shop.one_order (wanted INTEGER) AS (
  SELECT id, total FROM shop.orders WHERE id = :wanted;
);

EXEC shop.one_order (1);
