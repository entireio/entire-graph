The native parser starts as files arrive and defaults to one worker per
physical core. Use `--workers N` or `ENTIRE_GRAPH_WORKERS` to override the
default for `index`, `health`, `snapshot`, `symbols`, and `edges`. A worker panic
reports a partial failure for the affected file.
