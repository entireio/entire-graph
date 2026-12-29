C# nested types and their members now include the enclosing types in their
qualified names. For example, `Store.Record.m` and `Other.Record.m` have
distinct names and symbol IDs. Minimal API registrations such as
`app.MapGet("/x", Handler.Get)` still resolve inside deeply nested types.
The C# identity revision increases to refresh cached names and route edges.
