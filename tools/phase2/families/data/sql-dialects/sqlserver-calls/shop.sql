-- Every way to call a module. Dynamic SQL and linked servers give no call.
CREATE PROCEDURE dbo.helper @a int = 0, @out int = NULL OUTPUT AS
RETURN @a
GO
CREATE FUNCTION dbo.twice (@a int) RETURNS int AS BEGIN RETURN @a * 2 END
GO
CREATE FUNCTION dbo.series (@n int) RETURNS TABLE AS RETURN SELECT @n AS n
GO
CREATE PROCEDURE dbo.plain AS EXEC dbo.helper
GO
CREATE PROCEDURE dbo.named @a int AS
BEGIN
    DECLARE @rc int, @o int, @sql nvarchar(100) = N'EXEC dbo.twice'
    EXECUTE @rc = [dbo].[helper] @a = @a, @out = @o OUTPUT
    EXEC (@sql)
    EXEC sp_executesql @sql
    EXEC remote.shop.dbo.plain
END
GO
CREATE PROCEDURE dbo.queries @a int AS
BEGIN
    SELECT dbo.twice(s.n) FROM dbo.series(@a) AS s
    CREATE TABLE #rows (n int)
    INSERT #rows EXEC plain
END
GO
CREATE PROCEDURE dbo.dynamic @name sysname AS
BEGIN
    EXEC ('EXEC dbo.helper')
    EXEC @name
END
GO
