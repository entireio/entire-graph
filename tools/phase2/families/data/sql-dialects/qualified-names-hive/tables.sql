-- Table references keep their database too.
CREATE TABLE hr.t (id INT);
CREATE TABLE other.t (id INT);
CREATE VIEW other.v AS SELECT id FROM hr.t;
