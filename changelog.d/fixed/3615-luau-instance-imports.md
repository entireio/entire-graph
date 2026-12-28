Luau files now record imports such as `require(script.Parent.Rates)` and
resolve calls through the returned module in `Rates.luau`. The Lua identity
revision advances so cached Luau files gain the new relations.
