Ruby queries and literal table mappings now link to declared SQL tables
and views, including queries in tests, tracing blocks and error handlers.
Quoted query names retain their case. HTTP requests preserve paths built
from literal arrays or passed after a host, and exclude environment, hash
and cache lookups. Required keyword parameters identify HTTP clients
just as positional parameters do. Methods can use literal paths and
client constants declared later in their enclosing class or module.
Parenthesized clients and clients stored in class and global variables
retain their requests. When a constant is absent, requests keep the
known path prefix or suffix. Outbound requests no longer register local
routes. Tasks, tests and modules keep their own requests even with a
syntax error elsewhere in the file. Ruby revision 11 refreshes cached
dependencies.
