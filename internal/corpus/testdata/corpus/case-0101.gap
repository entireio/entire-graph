`source ./lib.zsh` yields IMPORTS file:main.zsh -> external:import:./lib.zsh
although lib.zsh is in the fixture, and there are no CALLS edges: run ->
helper (defined in lib.zsh) and file:main.zsh -> run (top-level `run`) are
missing. The equivalent bash fixture resolves the import to file:lib.sh and
links both calls.
