Ruby queries and literal table mappings now link to declared SQL tables
and views, including queries in tests, tracing blocks and error handlers.
Quoted names retain their case. Updates and deletes keep a table that
uses its own name as an alias. HTTP requests preserve paths built
from literal arrays or passed after a host, and exclude environment, hash
and cache lookups. Required keyword parameters identify HTTP clients
just as positional parameters do. Methods can use literal paths and
client constants declared later in their enclosing class or module.
Parenthesized clients and clients stored in class and global variables
retain their requests. Loop exits and conditional returns no longer
hide conflicting assignments, including writes inside a block.
Requests through client aliases keep their targets. Missing constants
still allow the known path prefix or suffix. Outbound requests no longer
register local routes. Tasks, tests and modules keep their own requests
even with a syntax error elsewhere in the file. Cleanup assignments and
loops that run at least once keep their client bindings. Expected query
text in matchers no longer creates table dependencies. Bound values, statement
names and query options no longer add table links. Nested query calls
retain their own dependencies. Query wrappers can take a connection
or label before a literal statement. HTTP requests keep relative
paths, explicit verbs and multiple targets without including headers,
bodies or lookup defaults. A client name alone no longer turns a key
into a relative request. Multi-target writes keep each destination.
Frozen request paths and SQL literals keep their links with or without
empty parentheses. Queries also retain links after
heredoc indentation cleanup and whitespace normalization. The SQL reader
applies whitespace changes before resolving comments and quoted table
names. Ruby revision 22 refreshes cached dependencies.
