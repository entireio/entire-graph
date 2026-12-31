In plain.js, outer() directly calls its nested function innerFn(), but there
is no CALLS outer -> innerFn edge. Instead outer gets a CALLS edge to doOther,
which is only called inside innerFn, and Panel in panel.tsx likewise gets
CALLS -> doThing, which only handleClick calls. Correct output would link
outer -> innerFn and attribute doOther/doThing only to the nested functions
that call them.

check: lacks CALLS JavaScript:plain.js:function:outer -> JavaScript:plain.js:function:innerFn
check: shows CALLS JavaScript:plain.js:function:outer -> JavaScript:plain.js:function:doOther
check: shows CALLS TypeScript:panel.tsx:function:Panel -> TypeScript:panel.tsx:function:doThing
