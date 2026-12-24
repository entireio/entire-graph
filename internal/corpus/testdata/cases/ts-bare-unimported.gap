`validate(3)` is called in app/main.ts and app/main2.js, but validate is never
imported there (only `used` is). The output still has CALLS run -> validate
and CALLS runjs -> validate (name_only) to lib/arr.ts. A bare call to an
unimported name should not be linked to a function in another file.

check: shows CALLS TypeScript:app/main.ts:function:run -> TypeScript:lib/arr.ts:function:validate
check: shows CALLS JavaScript:app/main2.js:function:runjs -> TypeScript:lib/arr.ts:function:validate
