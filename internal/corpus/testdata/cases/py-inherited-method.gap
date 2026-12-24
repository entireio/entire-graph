`Child().run()` in use_child should resolve to the inherited Base.run. The
output has only CONSTRUCTS use_child -> Child and no CALLS use_child ->
Base.run.

check: lacks CALLS Python:shapes.py:function:use_child -> Python:shapes.py:method:Base.run
