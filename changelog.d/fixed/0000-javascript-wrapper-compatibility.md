The opt-in JavaScript and TypeScript resolver retains the prior confidence
for ambiguous enclosing calls and return flows, including same-named
functions in sibling blocks and method homonyms. It resolves the actual
nested caller precisely. Updated language revisions invalidate the
affected caches.
