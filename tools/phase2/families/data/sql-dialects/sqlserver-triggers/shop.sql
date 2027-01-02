-- DML triggers depend on their ON table. DDL triggers have none.
CREATE TABLE dbo.Orders (Id int PRIMARY KEY, Total int NOT NULL);
CREATE TABLE dbo.Audit (Id int, Was int);
GO
CREATE VIEW dbo.open_orders AS SELECT Id, Total FROM dbo.Orders;
GO
CREATE PROCEDURE dbo.note @a int AS
INSERT INTO dbo.Audit (Id) VALUES (@a);
GO
CREATE TRIGGER [dbo].[track] ON [dbo].[Orders] AFTER UPDATE, DELETE AS
BEGIN
    IF UPDATE(Total)
        INSERT INTO dbo.Audit (Id, Was) SELECT d.Id, d.Total FROM deleted AS d;
    EXEC dbo.note 1;
END
GO
CREATE TRIGGER dbo.reroute ON dbo.open_orders INSTEAD OF INSERT NOT FOR REPLICATION AS
INSERT INTO dbo.Orders (Id, Total) SELECT Id, Total FROM inserted;
GO
CREATE TRIGGER guard ON DATABASE FOR DROP_TABLE AS
BEGIN
    RAISERROR('no', 16, 1)
    ROLLBACK
END
GO
DISABLE TRIGGER guard ON DATABASE
GO
