Zsh `source` and `.` now resolve local scripts and calls to their functions,
including in extensionless scripts with a Zsh shebang. Quoted paths keep
their subdirectories, and a directory variable must hold the script's
directory when the command runs. The Zsh identity revision advances so
cached snapshots pick up the resolved edges.
