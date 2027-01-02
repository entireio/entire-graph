With the Rust family selected, the full index tracks macro definitions
by name and file. Renaming or removing a macro rechecks readers of its
name. Editing an unrelated function body in the same file keeps other
files reusable. Old resolution fragments are discarded.
