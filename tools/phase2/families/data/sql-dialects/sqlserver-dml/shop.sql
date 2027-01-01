-- Table references in each kind of statement. Temporary tables and table
-- variables are not objects of the schema.
CREATE TABLE Sales.Orders (Id int, CustomerId int, Total money);
CREATE TABLE Sales.Customers (Id int, Name nvarchar(50));
CREATE TABLE Sales.Archive (Id int);
CREATE TABLE #scratch (Id int);
GO
CREATE PROCEDURE Sales.by_alias AS
UPDATE o SET o.Total = 0
FROM [Sales].[Orders] AS o WITH (ROWLOCK)
INNER JOIN SALES.customers c ON c.Id = o.CustomerId
GO
CREATE PROCEDURE Sales.purge AS
BEGIN
    DECLARE @gone TABLE (Id int)
    DELETE TOP (10) FROM Sales.Orders OUTPUT deleted.Id INTO @gone WHERE Total = 0
    INSERT INTO Sales.Archive SELECT Id FROM @gone
    SELECT Id INTO #copy FROM #scratch
    DROP TABLE #copy
END
GO
CREATE PROCEDURE Sales.sync AS
MERGE INTO Sales.Archive WITH (HOLDLOCK) AS a
USING (SELECT Id FROM Sales.Orders) AS o ON a.Id = o.Id
WHEN NOT MATCHED BY TARGET THEN INSERT (Id) VALUES (o.Id)
WHEN NOT MATCHED BY SOURCE THEN DELETE;
GO
CREATE PROCEDURE Sales.report AS
WITH Orders AS (SELECT CustomerId, SUM(Total) AS t FROM Sales.Customers GROUP BY CustomerId)
SELECT TOP 5 WITH TIES x.Name, Orders.t
FROM Orders OUTER APPLY (SELECT Name FROM Sales.Archive) AS x
ORDER BY t DESC
OPTION (MAXDOP 1)
GO
CREATE PROCEDURE Sales.walk AS
BEGIN
    DECLARE @id int
    DECLARE c CURSOR FAST_FORWARD FOR SELECT Id FROM Sales.Archive
    OPEN c
    FETCH NEXT FROM c INTO @id
    WHILE @@FETCH_STATUS = 0
    BEGIN
        IF EXISTS (SELECT 1 FROM Sales.Customers WHERE Id = @id) PRINT 'x'
        ELSE TRUNCATE TABLE Sales.Orders
        FETCH NEXT FROM c INTO @id
    END
    CLOSE c
    DEALLOCATE c
END
GO
