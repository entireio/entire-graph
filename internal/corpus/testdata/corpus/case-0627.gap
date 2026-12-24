Other.go calls fmt(x) without importing Helpers, yet the output resolves it to
Helpers.fmt. In the migration, table(:users) with `use Ecto.Migration` is
resolved to CoreComponents.table in an unrelated module. Only User.show ->
Helpers.fmt (which imports Helpers) is justified.
