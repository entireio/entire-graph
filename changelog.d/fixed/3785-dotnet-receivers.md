The full profile links C# calls on `foreach` variables and typed locals.
It distinguishes generic types by arity, follows straight-line assignments
and respects local scopes. It follows known factory returns, evaluates
arguments before applying `ref` and `out` writes and accounts for assignments
from earlier loop iterations. Interface defaults count when selecting an
implementation. C# revision 6 refreshes cached graphs with these targets.
