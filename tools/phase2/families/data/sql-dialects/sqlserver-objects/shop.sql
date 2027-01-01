-- Schema objects. Schemas, types, sequences and synonyms are not symbols.
CREATE SCHEMA Sales AUTHORIZATION dbo;
GO
CREATE TYPE Sales.Code FROM varchar(10) NOT NULL;
CREATE SEQUENCE Sales.Numbers AS int START WITH 1 INCREMENT BY 1;
GO
CREATE TABLE Sales.Customers (
    Id int NOT NULL CONSTRAINT DF_Id DEFAULT (NEXT VALUE FOR Sales.Numbers),
    Code Sales.Code COLLATE Latin1_General_CI_AS SPARSE NULL,
    Guid uniqueidentifier ROWGUIDCOL DEFAULT NEWID(),
    CONSTRAINT PK_Customers PRIMARY KEY NONCLUSTERED (Id)
) WITH (DATA_COMPRESSION = PAGE);
CREATE TABLE Sales.Orders (
    Id bigint IDENTITY(1, 1) NOT FOR REPLICATION PRIMARY KEY,
    Price money NOT NULL CHECK (Price >= 0),
    Quantity int NOT NULL,
    Total AS (Price * Quantity) PERSISTED,
    Doc xml NULL,
    CustomerId int NOT NULL,
    ValidFrom datetime2(7) GENERATED ALWAYS AS ROW START HIDDEN NOT NULL,
    ValidTo datetime2(7) GENERATED ALWAYS AS ROW END HIDDEN NOT NULL,
    PERIOD FOR SYSTEM_TIME (ValidFrom, ValidTo),
    INDEX IX_Inline NONCLUSTERED (Quantity)
) WITH (SYSTEM_VERSIONING = ON);
GO
ALTER TABLE [Sales].[Orders] WITH CHECK ADD CONSTRAINT [FK_Customer]
    FOREIGN KEY ([CustomerId]) REFERENCES [Sales].[Customers] ([Id]) ON DELETE CASCADE
GO
ALTER TABLE [Sales].[Orders] CHECK CONSTRAINT [FK_Customer]
GO
CREATE UNIQUE NONCLUSTERED INDEX [IX_Total] ON [Sales].[Orders] ([Total] DESC)
    INCLUDE ([Price]) WHERE Quantity > 0 WITH (ONLINE = ON) ON [PRIMARY]
GO
CREATE SYNONYM dbo.O FOR Sales.Orders;
GRANT SELECT, INSERT ON Sales.Orders TO public WITH GRANT OPTION;
EXEC sys.sp_addextendedproperty @name = N'MS_Description', @value = N'Orders'
GO
