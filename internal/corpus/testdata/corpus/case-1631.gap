aliased() calls WS.open() with WS = Workspace imported as an alias, but the
output emits CALLS to both Door.open and Workspace.open. Door is a different
class; the non-aliased control correctly resolves only to Workspace.open. The
edge to Door.open is wrong.
