-- Table references keep their schema too.
CREATE TABLE hr.t (id INT);
CREATE TABLE other.t (id INT);
CREATE TABLE `hr.eu`.t (id INT);
CREATE VIEW other.v AS SELECT id FROM hr.t;
CREATE VIEW hr.v AS SELECT id FROM `hr.eu`.t;
