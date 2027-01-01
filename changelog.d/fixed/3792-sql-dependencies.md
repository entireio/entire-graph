Full SQL snapshots link reads to uniquely declared views and keep test-only
tables and views out of production dependencies. The core revision advances
so cached snapshots use the same SQL resolution rules in both engines.
