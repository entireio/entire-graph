Python declaration recovery now uses the remaining parser time budget.
A timeout keeps the original declarations and syntax error visible and
prevents caching the incomplete snapshot. The Python identity revision
advances to invalidate earlier cached results.
