The full profile links C# calls on `foreach` variables and typed locals.
It distinguishes generic types by arity, follows straight-line assignments
and respects local scopes. For `var x = (Job)value;`, member lookup uses
the cast type `Job`, including through parentheses and postfix `!`.
It follows known factory returns, evaluates arguments before applying
`ref` and `out` writes and accounts for assignments from earlier loop
iterations. Interface defaults count when selecting an implementation.
Declaring a callback preserves the outer receiver. Calls through delegate
copies apply captured writes after argument evaluation.
Delegates can carry over to the next loop iteration. Nested callbacks see
assignments in their callers, and stored writers can run again after a
reassignment. Comparing delegates leaves the receiver unchanged. A definite
write in a directly invoked callback replaces the previous value. A loop
can carry a writer past a skipped reset. Unawaited calls guarantee only
writes before suspension. An iterator runs on enumeration. Awaiting a
configured task observes its completion, and an already completed task
can continue immediately. Parentheses and postfix `!` preserve constructor
types. In a `foreach` loop, iteration variables shadow fields only in the
body, including when the loop deconstructs a tuple. In an incomplete loop
with a bare tuple target, the collection keeps its earlier receiver and
the body falls back to the local’s declared type. Only a verified framework
task owner establishes immediate completion, including through local
and global aliases. C# revision 15 refreshes cached graphs with these
targets.
