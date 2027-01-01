Ruby queries and literal table mappings now link to declared SQL tables
and views, including queries in tests, tracing blocks and error handlers.
Quoted query names retain their case. HTTP requests preserve paths built
from literal arrays or passed after a host, and exclude environment, hash
and cache lookups. Required keyword parameters identify HTTP clients
just as positional parameters do. Outbound requests no longer register
local routes. Tasks, tests and modules keep their own requests, even with
a syntax error elsewhere in the file. The Ruby revision advances to
refresh cached dependencies.
