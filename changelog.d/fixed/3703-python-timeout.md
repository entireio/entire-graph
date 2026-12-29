Python and Rust declaration recovery share the first parse's time budget.
If recovery runs out of time, workers keep the original declarations and
syntax error and report the timeout. The Python and Rust identity revisions
advance to invalidate cached results that could be missing declarations.
