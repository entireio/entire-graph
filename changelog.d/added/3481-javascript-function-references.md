JavaScript callbacks no longer inflate caller counts. Full snapshots record
function values in arguments, objects and defaults as `X-ENTIRE:REFERENCES`.
`impact` lists them separately under References. The JavaScript identity
revision increases so cached graphs reflect the new edges.
