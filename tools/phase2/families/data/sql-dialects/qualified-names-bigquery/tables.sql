-- Table references keep their schema too.
CREATE TABLE hr.t (id INT64);
CREATE TABLE other.t (id INT64);
CREATE VIEW other.v AS SELECT id FROM `acme.hr.t`;
