`source ./lib.zsh` yields IMPORTS file:main.zsh -> external:import:./lib.zsh
although lib.zsh is in the fixture, and there are no CALLS edges: run ->
helper (defined in lib.zsh) and file:main.zsh -> run (top-level `run`) are
missing. The equivalent bash fixture resolves the import to file:lib.sh and
links both calls.

check: shows IMPORTS file:main.zsh -> external:import:./lib.zsh
check: lacks IMPORTS file:main.zsh -> file:lib.zsh
check: lacks CALLS Zsh:main.zsh:function:run -> Zsh:lib.zsh:function:helper
