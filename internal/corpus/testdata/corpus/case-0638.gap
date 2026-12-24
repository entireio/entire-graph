src/page.ts has no imports, yet CALLS render -> util.ts parseInt and fetch
bind the global builtins parseInt and fetch to unrelated same-named functions,
while String and Number are correctly not bound. The parseInt and fetch edges
should be absent for consistency.
