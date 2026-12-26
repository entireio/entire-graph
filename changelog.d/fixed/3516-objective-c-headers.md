A `.h` header that the C grammar rejects is indexed as Objective-C when it
contains Objective-C messages, blocks or `@` literals, even without an import,
and no longer reports `E_PARSE_ERROR` for them. Pointer-type arguments to a
declaration macro defined in the same file, such as `DECL(make, void, void *,
int *)`, no longer cause a parse error or hide the declaration that follows.
