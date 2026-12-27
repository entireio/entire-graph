Zsh `source` and `.` now resolve local scripts and calls to their functions,
including in extensionless scripts with a Zsh shebang. Quoted paths keep
their subdirectories. A function can use the script directory captured
at the top level. Missing or dynamic paths no longer link commands to
unrelated functions by name. Local calls keep the same confidence with
or without imports. The Zsh identity revision advances so cached
snapshots pick up these changes.
