-- Table references keep their schema too.
CREATE TABLE hr.t (id INT);
GO
CREATE TABLE other.t (id INT);
GO
CREATE TABLE [hr.eu].t (id INT);
GO
CREATE VIEW other.v AS SELECT id FROM hr.t;
GO
CREATE VIEW hr.v AS SELECT id FROM [hr.eu].t;
GO
