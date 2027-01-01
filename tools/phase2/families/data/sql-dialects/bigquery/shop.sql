-- Three-part names in backticks, QUALIFY and a temporary function.
CREATE TEMP FUNCTION doubled(x INT64) RETURNS INT64 AS (x * 2);

CREATE OR REPLACE TABLE `acme.shop.orders` (id INT64, total INT64) PARTITION BY RANGE_BUCKET(id, GENERATE_ARRAY(0, 100, 10));

CREATE OR REPLACE VIEW `acme.shop.latest_orders` AS
SELECT id, total
FROM `acme.shop.orders`
WHERE total > 0
QUALIFY ROW_NUMBER() OVER (PARTITION BY id ORDER BY total DESC) = 1;

SELECT id, doubled(total) AS total FROM `acme.shop.latest_orders`;
