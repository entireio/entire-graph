-- Bracketed names, an identity column and a write inside a procedure.
CREATE TABLE [dbo].[Orders] ([Id] int IDENTITY(1, 1) PRIMARY KEY, [Total] money NOT NULL);
GO
CREATE OR ALTER PROCEDURE [dbo].[helper] @a int AS
BEGIN
    SET NOCOUNT ON;
    UPDATE [dbo].[Orders] SET [Total] = 0 WHERE [Id] = @a;
END
GO
