-- Table references keep their schema too.
CREATE TABLE hr.t (id NUMBER);
CREATE TABLE other.t (id NUMBER);
CREATE TABLE "HR.EU".t (id NUMBER);
CREATE VIEW other.v AS SELECT id FROM hr.t;
CREATE VIEW hr.v AS SELECT id FROM "HR.EU".t;
