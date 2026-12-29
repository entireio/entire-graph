C functions keep their names, signatures and calls when an annotation
precedes the definition or appears between the return type and name, as in
`static int __init helper(void)`. A prefix such as `MARK_API()` no longer
becomes a function or a file-level call, even when its arguments span
multiple lines. The C cache refresh restores functions hidden by
commented-out multiline directives or a backslash followed by a trailing
comment on a directive.
