Zsh `source` and `.` now resolve local scripts and calls to their functions,
including in extensionless scripts with a Zsh shebang. Quoted paths keep
their subdirectories. A function can use the script directory captured
at the top level before any reassignment of `$0`. Functions sourced in a
child shell stay in that shell. Process substitutions, missing files and
other dynamic paths no longer link commands to unrelated functions.
Local calls keep the same confidence with or without imports. The Zsh
identity revision advances so cached snapshots pick up these changes.
