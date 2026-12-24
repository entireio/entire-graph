`validate(3)` is called in app/main.ts and app/main2.js, but validate is never
imported there (only `used` is). The output still has CALLS run -> validate
and CALLS runjs -> validate (name_only) to lib/arr.ts. A bare call to an
unimported name should not be linked to a function in another file.
