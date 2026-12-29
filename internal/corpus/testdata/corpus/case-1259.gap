In plain.js, outer() gets a CALLS edge to doOther, which is only called inside
its nested function innerFn, and Panel in panel.tsx likewise gets CALLS ->
doThing, which only handleClick calls. Correct output would attribute
doOther/doThing only to the nested functions that call them.

check: shows CALLS JavaScript:plain.js:function:outer -> JavaScript:plain.js:function:doOther
check: shows CALLS TypeScript:panel.tsx:function:Panel -> TypeScript:panel.tsx:function:doThing
