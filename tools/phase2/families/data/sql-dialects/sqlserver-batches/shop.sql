-- Session settings, client lines, counted batches and names that hold quotes.
:setvar SchemaName dbo
USE [shop];
GO
SET ANSI_NULLS ON
GO
SET QUOTED_IDENTIFIER ON
GO
/* A separator in a comment is not one:
GO
*/
IF OBJECT_ID(N'[dbo].[it''s]', N'U') IS NOT NULL
    DROP TABLE [dbo].[it's]
GO
CREATE TABLE [dbo].[it's] (
    [Id] int IDENTITY(1, 1) NOT NULL,
    [Say "hi"] nvarchar(max) NULL,
    CONSTRAINT [PK_its] PRIMARY KEY CLUSTERED ([Id] ASC) WITH (PAD_INDEX = OFF) ON [PRIMARY]
) ON [PRIMARY] TEXTIMAGE_ON [PRIMARY]
GO
PRINT 'rows'
INSERT INTO [dbo].[it's] DEFAULT VALUES
GO 5
CREATE TABLE [dbo].[a--b] ([Id] int NOT NULL)
go
CREATE VIEW [dbo].[both] AS
SELECT x.[Id] FROM [dbo].[it's] AS x CROSS JOIN shop.dbo.[a--b] AS y
GO
