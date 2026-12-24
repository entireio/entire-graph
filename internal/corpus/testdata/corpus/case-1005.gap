a.py and base.py never import NotImplementedError and use the builtin, and
a.py calls the builtin open(), yet CONSTRUCTS todo ->
errors.NotImplementedError, CONSTRUCTS todo3 -> errors.NotImplementedError and
CALLS op -> errors.open are emitted (name_only) to same-named definitions in
another module. Only b.py, which imports NotImplementedError, should link to
it.
