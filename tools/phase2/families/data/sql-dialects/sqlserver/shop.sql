-- GO separates batches. EXEC calls a procedure without parentheses.
CREATE TABLE dbo.Orders (Id int PRIMARY KEY, Total int NOT NULL);
GO
CREATE PROCEDURE dbo.helper @a int AS
BEGIN
    SELECT Id, Total FROM dbo.Orders WHERE Id = @a;
END
GO
CREATE PROCEDURE dbo.run @a int AS
BEGIN
    SELECT Id FROM dbo.Orders WHERE Id = @a;
    EXEC dbo.helper @a;
END
GO
