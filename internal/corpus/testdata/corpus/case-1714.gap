plainName calls 野(), 𠮷野家() and 東京タワー(), all defined in the same file, but no
CALLS edges are emitted. Calls to functions whose names are non-ASCII are
lost. Correct output would have three CALLS edges from plainName.

check: lacks CALLS TypeScript:a.ts:function:plainName -> TypeScript:a.ts:function:野
check: lacks CALLS TypeScript:a.ts:function:plainName -> TypeScript:a.ts:function:東京タワー
