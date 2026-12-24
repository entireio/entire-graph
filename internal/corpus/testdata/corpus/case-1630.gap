consumer2 calls WS.open() where WS aliases other/workspace2.py Workspace, yet
the output adds CALLS run2 -> Door.open as well as Workspace.open. Door is an
unrelated class that merely has a method of the same name. Only Workspace.open
should be the target.
