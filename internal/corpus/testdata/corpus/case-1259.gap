Calls inside innerFn and handleClick are still attributed to the enclosing outer and Panel functions as well.

check: shows CALLS JavaScript:plain.js:function:outer -> JavaScript:plain.js:function:doOther
check: shows CALLS TypeScript:panel.tsx:function:Panel -> TypeScript:panel.tsx:function:doThing
