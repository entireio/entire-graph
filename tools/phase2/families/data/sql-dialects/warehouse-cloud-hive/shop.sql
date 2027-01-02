-- Storage clauses, FROM before INSERT, macros and Java functions.
SET hive.exec.dynamic.partition.mode=nonstrict;
CREATE TABLE shop.users (id BIGINT, name STRING COMMENT "the buyer's name", PRIMARY KEY (id) DISABLE NOVALIDATE) STORED AS ORC;
CREATE EXTERNAL TABLE IF NOT EXISTS shop.orders (
  id BIGINT, user_id BIGINT, skus ARRAY<STRING>, attrs MAP<STRING, ARRAY<INT>>,
  CONSTRAINT buyer FOREIGN KEY (user_id) REFERENCES shop.users (id) DISABLE NOVALIDATE
)
COMMENT 'one row per order'
PARTITIONED BY (day STRING)
CLUSTERED BY (id) SORTED BY (id ASC) INTO 4 BUCKETS
ROW FORMAT DELIMITED FIELDS TERMINATED BY '\;' COLLECTION ITEMS TERMINATED BY ','
STORED AS TEXTFILE
LOCATION '/data/orders'
TBLPROPERTIES ('skip.header.line.count' = '1');
CREATE TABLE shop.orders_empty LIKE shop.orders STORED AS ORC;
CREATE TABLE shop.order_skus STORED AS PARQUET AS SELECT id, sku FROM shop.orders LATERAL VIEW explode(skus) s AS sku;
CREATE TEMPORARY TABLE staging (id BIGINT) ROW FORMAT SERDE 'org.apache.hadoop.hive.serde2.OpenCSVSerde' WITH SERDEPROPERTIES ('separatorChar' = '\t');

CREATE VIEW IF NOT EXISTS shop.named_orders (id COMMENT 'order', name) PARTITIONED ON (day) AS
SELECT o.id, u.name, o.day FROM `shop`.`orders` o LEFT SEMI JOIN shop.users u ON (o.user_id = u.id) DISTRIBUTE BY id SORT BY id;
CREATE MATERIALIZED VIEW shop.totals DISABLE REWRITE STORED AS ORC AS SELECT count(*) AS n FROM shop.orders;

CREATE TEMPORARY MACRO plus_one(x INT) x + 1;
CREATE TEMPORARY MACRO plus_two(x INT) plus_one(x) + 1;
CREATE FUNCTION shop.clean AS 'com.example.hive.Clean' USING JAR 'hdfs:///jars/clean.jar';
CREATE SCHEDULED QUERY nightly CRON '0 0 * * * ? *' AS INSERT INTO shop.order_skus SELECT plus_one(id), 'x' FROM shop.orders;

FROM shop.orders o
INSERT OVERWRITE TABLE shop.orders_empty PARTITION (day) SELECT id, user_id, skus, attrs, day WHERE id > 1
INSERT INTO TABLE staging SELECT id;
