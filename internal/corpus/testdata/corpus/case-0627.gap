In the migration, table(:users) with `use Ecto.Migration` is resolved to
CoreComponents.table in an unrelated module. A module with `use` is left to
the name match, so the bare call is not judged by what the module can reach.

check: shows CALLS Elixir:priv/migrations/20240101_create_users.exs:method:MyApp.Repo.Migrations.CreateUsers.change -> Elixir:lib/core_components.ex:method:CoreComponents.table
