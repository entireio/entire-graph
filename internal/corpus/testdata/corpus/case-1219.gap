`export // barrel` followed by `* from './z'` on the next line is not
recognised as a re-export. main.ts run calls x(), which is defined in
lib/z.ts, but there is no CALLS edge and no IMPORTS edge from lib/index.ts to
lib/z.ts. Correct output would resolve run -> x through the barrel just as a
plain `export * from './z'` does.

check: lacks IMPORTS file:lib/index.ts -> file:lib/z.ts
check: lacks CALLS TypeScript:main.ts:function:run -> TypeScript:lib/z.ts:function:x
