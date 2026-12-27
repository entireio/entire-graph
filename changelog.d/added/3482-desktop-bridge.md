A desktop bridge call now reaches its Rust command: in the full profile, a
JavaScript or TypeScript `invoke("name", ...)` imported from
`@tauri-apps/api/core` gets a `CALLS` edge with `desktop_command_match`
evidence to the one Rust function marked as a command under that name,
honouring a literal `rename`. A computed name, a name two commands share or
an `invoke` from another module gets none.
