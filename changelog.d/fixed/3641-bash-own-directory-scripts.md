Bash: a script run or sourced through a path built from its own directory
(`"$(dirname "$0")/b.sh"`, or `"$here/b.sh"` after
`here=$(cd "$(dirname "$0")" && pwd)`, when nothing else in the file writes
`here`, the file runs no `eval`, computed command or `alias`, the directory
is not computed after a `cd`, and no sourced file may change it) and a script
run through `python`, `python3`, `node`, `ruby`, `bash` or `sh` (and
`python2`, `nodejs`) are now edges to that file when it exists.
A function body counts from its definition on, and `trap` code from its
`trap` on, so cleanup and error traps, tool checks such as
`command -v "$1"` and functions that `pushd` after the directory is taken
keep the edge. A shell function or alias named like the interpreter, `bash`,
`sh`, `source` or `.` anywhere in the script may run instead of it, so that
file gets no edge, also when the command comes before the function. The Bash
identity revision goes from 1 to 2, so cached Bash results are rebuilt once.
