count, cond and plain call sql through tagged templates (sql`...` and
sql<number>`...`), but no CALLS edges to sql are emitted for any of them. A
tagged template is a call to the imported function sql.
