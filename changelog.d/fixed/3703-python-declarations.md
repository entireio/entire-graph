Python can recover functions, classes and methods after an unclosed bracket.
Recovered symbols carry `recovered: true`, and the file keeps its parse error.
The retry preserves imports in the damaged region. Schema 1.7 advertises
`symbol_recovery` so older compact snapshot readers can skip the new field.
The Python identity revision advances to refresh cached declarations and imports.
