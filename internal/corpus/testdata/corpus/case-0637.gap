src/page.js has no imports and calls the global fetch('/x'), but the output
has CALLS render -> src/util.js fetch. A global builtin call should not bind
to an unrelated same-named function in a file that is not imported; that edge
should be absent (the HTTP_CALLS edge is right).

check: shows CALLS JavaScript:src/page.js:function:render -> JavaScript:src/util.js:function:fetch
