Calls to a same-named local helper are not linked. control() declares `const
helper = () => 3` and calls helper(), but there is no CALLS control ->
helper#2 edge. blockCase() calls helper() after the block-scoped inner const
ends, so it should call the top-level helper, but there is no CALLS blockCase
-> helper edge either. Only loopCase gets a CALLS edge.

check: lacks CALLS JavaScript:a.js:function:control -> JavaScript:a.js:function:helper#sig:9619d75c38306f79#2
check: lacks CALLS JavaScript:a.js:function:blockCase -> JavaScript:a.js:function:helper#sig:92b006754af76ca6
