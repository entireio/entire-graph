In consumer.js `entry` is a `for (const entry of entries)` loop variable, so
`entry()` is a call to the local, yet CALLS findNamed -> declaration.js:entry
is recorded. consumer.js also does not import declaration.js at all, so
`other()` binding to declaration.js is unsupported. The locally shadowed call
should not resolve to the unrelated exported function.

check: shows CALLS JavaScript:consumer.js:function:findNamed -> JavaScript:declaration.js:function:entry
