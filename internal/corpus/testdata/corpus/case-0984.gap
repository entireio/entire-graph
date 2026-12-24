v.sql is valid SQL but the deeply nested JOIN view makes the parse produce
errors, and the symbols for views big and small and table t2 are missing; only
table t1 is emitted and USES_TYPE is attributed to file:v.sql instead of a
view. The following CREATE statements should still be indexed.

check: shows USES_TYPE file:v.sql -> SQL:v.sql:table:t1
check: lacks symbol SQL:v.sql:view:big 
