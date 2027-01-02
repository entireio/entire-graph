-- Only the other database defines solo. The view names hr.
CREATE TABLE other.solo (id Int32) ENGINE = Memory;
CREATE VIEW other.run_solo AS SELECT id FROM hr.solo;
