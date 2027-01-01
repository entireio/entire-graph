The full profile links C# calls on `foreach` variables and typed locals.
It distinguishes generic types by arity, accounts for writes that change
a local's value and selects an overload when only one accepts the argument
count. C# revision 6 refreshes cached graphs with these call targets.
