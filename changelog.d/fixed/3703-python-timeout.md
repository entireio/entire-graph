Python declaration recovery now uses the remaining parser time budget.
If recovery times out, parallel workers keep the original declarations
and syntax error and report the timeout to prevent caching incomplete
results. The Python identity revision advances to invalidate earlier
cached results.
