Other.go calls fmt(x) without importing Helpers, yet the output resolves it to
Helpers.fmt. In the migration, table(:users) with `use Ecto.Migration` is
resolved to CoreComponents.table in an unrelated module. Only User.show ->
Helpers.fmt (which imports Helpers) is justified.

check: shows CALLS Elixir:lib/other.ex:method:Other.go -> Elixir:lib/helpers.ex:method:Helpers.fmt
check: shows CALLS Elixir:priv/migrations/20240101_create_users.exs:method:MyApp.Repo.Migrations.CreateUsers.change -> Elixir:lib/core_components.ex:method:CoreComponents.table
