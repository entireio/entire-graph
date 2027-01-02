-- Connector properties, three-part names and a lambda.
CREATE TABLE hive.shop.orders (id bigint, prices array(double)) WITH (format = 'ORC');

CREATE VIEW hive.shop.order_totals AS
SELECT id, reduce(prices, 0e0, (total, price) -> total + price, total -> total) AS total
FROM hive.shop.orders;

CREATE FUNCTION hive.shop.doubled(x bigint) RETURNS bigint RETURN x * 2;
