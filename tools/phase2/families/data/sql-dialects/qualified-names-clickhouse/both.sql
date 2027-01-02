-- Functions have no database, so only tables can be qualified.
CREATE TABLE hr.t (id Int32) ENGINE = Memory;
CREATE TABLE other.t (id Int32) ENGINE = Memory;
CREATE TABLE `hr.eu`.t (id Int32) ENGINE = Memory;
CREATE VIEW other.v AS SELECT id FROM hr.t;
CREATE VIEW hr.v AS SELECT id FROM `hr.eu`.t;
