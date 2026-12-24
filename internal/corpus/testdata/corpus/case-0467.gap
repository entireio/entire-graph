In ctl/src/lib.rs, `a()` calls internal_storage::connect(), which is the
dependency path ../storage, but the output resolves CALLS a ->
cache/src/lib.rs connect. No call edge targets storage/src/lib.rs connect at
all. app/src/main.rs `db::connect()`, where db is a renamed path dependency on
internal-storage, also has no CALLS edge. Correct output would link a and main
to the storage connect, and only b and c to cache connect.
