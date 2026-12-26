Bash: a script run or sourced through a path built from its own directory
(`"$(dirname "$0")/b.sh"`, or `"$here/b.sh"` after
`here=$(cd "$(dirname "$0")" && pwd)`) and a script run through `python3`,
`node`, `ruby`, `bash` or `sh` are now edges to that file when it exists.
