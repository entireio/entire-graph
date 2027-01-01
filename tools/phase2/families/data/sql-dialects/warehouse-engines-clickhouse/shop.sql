-- Every form of table and view, a dictionary and lambda functions.
CREATE DATABASE IF NOT EXISTS shop ON CLUSTER main ENGINE = Atomic;

CREATE TABLE IF NOT EXISTS shop.orders ON CLUSTER main
(
    id UInt64 CODEC(Delta, ZSTD),
    buyer LowCardinality(String) DEFAULT 'it\'s nobody',
    tags Array(String),
    total Decimal(10, 2) COMMENT 'gross; with tax',
    day Date MATERIALIZED toDate(now()),
    INDEX by_total total TYPE minmax GRANULARITY 4,
    CONSTRAINT positive CHECK total > 0
)
ENGINE = MergeTree
PARTITION BY toYYYYMM(day)
ORDER BY (id, day)
TTL day + INTERVAL 1 YEAR
SETTINGS index_granularity = 8192;

CREATE TABLE `shop`.`totals` (buyer String, total Decimal(38, 2)) ENGINE = SummingMergeTree ORDER BY buyer;
CREATE TABLE shop.orders_copy AS shop.orders; # structure only
CREATE TABLE shop.orders_all AS shop.orders ENGINE = Distributed(main, shop, orders, rand());
CREATE OR REPLACE TABLE shop.large ENGINE = Memory AS SELECT * EXCEPT (tags) FROM shop.orders FINAL WHERE total > 100;

CREATE FUNCTION doubled AS (x) -> x * 2;
CREATE OR REPLACE FUNCTION quadrupled ON CLUSTER main AS (x) -> doubled(doubled(x));

CREATE MATERIALIZED VIEW shop.totals_mv TO shop.totals AS
WITH 0 AS least
SELECT buyer, sum(total) AS total
FROM shop.orders PREWHERE total > 0 WHERE buyer != ''
GROUP BY buyer WITH TOTALS;

CREATE MATERIALIZED VIEW shop.daily REFRESH EVERY 1 DAY ENGINE = MergeTree ORDER BY day EMPTY AS
SELECT day, count() AS n FROM shop.orders_all GROUP BY day;

CREATE VIEW shop.report AS
SELECT doubled(o.total) AS twice, arrayMap((t, i) -> concat(t, '!'), tags, [1, 2]) AS loud, t.buyer
FROM shop.orders AS o
GLOBAL ANY LEFT JOIN shop.totals AS t USING (buyer)
ARRAY JOIN tags AS tag
ORDER BY twice
LIMIT 1 BY buyer
SETTINGS max_threads = 1;

CREATE VIEW shop.by_buyer AS SELECT * FROM shop.orders WHERE buyer = {buyer:String};

CREATE DICTIONARY shop.buyers (id UInt64, name String DEFAULT '')
PRIMARY KEY id
SOURCE(CLICKHOUSE(TABLE 'orders' DB 'shop'))
LAYOUT(FLAT())
LIFETIME(MIN 0 MAX 300);

INSERT INTO shop.totals SELECT buyer, total FROM shop.large;
OPTIMIZE TABLE shop.totals FINAL;
