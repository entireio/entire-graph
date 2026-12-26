Bash: a script run or sourced through a path built from its own directory
(`"$(dirname "$0")/b.sh"`, or `"$here/b.sh"` after
`here=$(cd "$(dirname "$0")" && pwd)`, when nothing else in the file writes
`here`, the file runs no `eval` or computed command, the directory is not
computed after a `cd`, and no sourced file may change it) and a script run
through `python`, `python3`, `node`, `ruby`, `bash` or `sh` (and `python2`,
`nodejs`) are now edges to that file when it exists.
