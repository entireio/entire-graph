caller() and inner() each do 'from .helper import target' before calling
target(). Each is linked to pkg/helper.py target, but also to pkg/mod.py
target (exact), which is wrong. Only other_caller, which uses the module-level name,
should call mod.py target.

check: shows CALLS Python:pkg/mod.py:function:caller -> Python:pkg/mod.py:function:target
check: shows CALLS Python:pkg/mod.py:function:inner -> Python:pkg/mod.py:function:target
