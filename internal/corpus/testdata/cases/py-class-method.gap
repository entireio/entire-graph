`WS.open()` where WS is an alias of Workspace produces CALLS aliased ->
Door.open in addition to Workspace.open. Door is never imported or referenced
in aliased.py, so that edge is wrong; only Workspace.open should be linked, as
in the control case.

check: shows CALLS Python:aliased.py:function:aliased -> Python:ws.py:method:Door.open
