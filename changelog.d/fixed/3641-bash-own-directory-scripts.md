Bash: a script run or sourced through a path built from its own directory
(`"$(dirname "$0")/b.sh"`, or `"$here/b.sh"` after
`here=$(cd "$(dirname "$0")" && pwd)`, when the file names `here` nowhere
else and runs no `eval`) and a script run through `python`, `python3`,
`node`, `ruby`, `bash` or `sh` (and `python2`, `nodejs`) are now edges to
that file when it exists.
