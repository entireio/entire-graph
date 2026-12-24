`static { boot(); }` in class C calls the imported boot, but the output has no
CALLS edge to h.ts boot (only C.x -> mk from the field initializer). Correct
output would include a CALLS edge from the class or its static block to boot.

check: lacks CALLS TypeScript:c.ts:class:C -> TypeScript:h.ts:function:boot
