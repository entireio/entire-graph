Luau files now record imports such as `require(script.Parent.Rates)` and
resolve calls through the returned module in `Rates.luau`. In `init.luau`,
`script` represents the containing directory. The Lua identity revision
advances to refresh cached imports and calls for these modules.
