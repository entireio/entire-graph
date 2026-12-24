caller() and inner() each do 'from .helper import target' before calling
target(), but both resolve to pkg/mod.py target (exact) instead of
pkg/helper.py target. Only other_caller, which uses the module-level name,
should call mod.py target.

check: shows CALLS Python:pkg/mod.py:function:caller -> Python:pkg/mod.py:function:target
check: shows CALLS Python:pkg/mod.py:function:inner -> Python:pkg/mod.py:function:target
check: lacks CALLS Python:pkg/mod.py:function:caller -> Python:pkg/helper.py:function:target
