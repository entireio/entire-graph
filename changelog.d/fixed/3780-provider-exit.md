When a signal kills the Rust provider during a snapshot, the command reports
the termination signal instead of an unexplained end of stream.
On Windows, a provider that exits while receiving input now reports its
exit status even when the write fails with a native pipe error.
