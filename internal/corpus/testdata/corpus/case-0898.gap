In v1.ts there is no import of spec.ts, and 'other' is a local const merely
passed to submit(), yet CALLS plain -> b/spec.ts other is emitted. Correct
output has no such edge (and shorthand/plain should only call submit); the
local variable shadows the same-named function in another file.

check: shows CALLS TypeScript:a/v1.ts:function:plain -> TypeScript:b/spec.ts:function:other
