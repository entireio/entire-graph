-- Header forms of procedures, functions and views.
CREATE TABLE dbo.Orders (Id int PRIMARY KEY, Total money NOT NULL);
GO
CREATE TYPE dbo.IdList AS TABLE (Id int NOT NULL PRIMARY KEY);
GO
CREATE OR ALTER PROC [dbo].[bare]
    @Ids dbo.IdList READONLY,
    @Name AS nvarchar(max) = N'none',
    @Count int = NULL OUTPUT
WITH RECOMPILE, EXECUTE AS OWNER
AS
SET NOCOUNT ON
SELECT @Count = COUNT(*) FROM Orders AS o JOIN @Ids AS i ON i.Id = o.Id
RETURN 0
GO
CREATE PROCEDURE dbo.block (@a int) AS
BEGIN
    BEGIN TRY
        BEGIN TRANSACTION
        UPDATE dbo.Orders SET Total += 1 WHERE Id = @a
        COMMIT TRANSACTION
    END TRY
    BEGIN CATCH
        IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION;
        THROW;
    END CATCH
END
GO
CREATE FUNCTION dbo.total (@a int) RETURNS money WITH SCHEMABINDING AS
BEGIN
    DECLARE @t money
    SELECT @t = Total FROM dbo.Orders WHERE Id = @a
    RETURN ISNULL(@t, 0)
END
GO
CREATE FUNCTION dbo.recent (@n int) RETURNS TABLE AS
RETURN (SELECT TOP (@n) Id FROM dbo.Orders ORDER BY Id DESC)
GO
CREATE FUNCTION dbo.listed (@n int) RETURNS @r TABLE (Id int) AS
BEGIN
    INSERT @r (Id) SELECT Id FROM dbo.Orders WHERE Id < @n
    RETURN
END
GO
CREATE VIEW dbo.big (Id) WITH SCHEMABINDING AS
SELECT Id FROM dbo.Orders WHERE Total > 100 WITH CHECK OPTION
GO
