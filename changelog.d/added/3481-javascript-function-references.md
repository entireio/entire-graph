JavaScript callbacks no longer inflate caller counts. Fast and full snapshots
record function values in arguments, objects and defaults as
`X-ENTIRE:REFERENCES`, including callbacks assigned to local variables.
`impact` lists them separately under References.
The JavaScript identity revision increases so cached graphs reflect the new
edges and exclude export-only references.
