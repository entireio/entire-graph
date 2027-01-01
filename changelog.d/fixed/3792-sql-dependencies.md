Full SQL snapshots link reads to uniquely declared views and respect local
VALUES bindings. Both ends of a foreign key now stay in the production
or test schema where the constraint was declared. The core and SQL
revisions advance to refresh cached dependencies in both engines.
