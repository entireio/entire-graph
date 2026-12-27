A desktop bridge call now reaches its Rust command: in the full profile, a
JavaScript or TypeScript `invoke("name", ...)` imported by name from the
bridge package gets a `CALLS` edge with `desktop_command_match` evidence to
the one Rust function marked as a command under that name, honouring a
literal `rename`; a call outside every function is the file's own. A computed
name, a name two commands share, an `invoke` from another module or bound
elsewhere in the file, and a command of a crate whose code builds a plugin
get none.
