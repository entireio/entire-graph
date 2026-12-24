CALLS Inline.r -> Read and CALLS take -> Close are emitted although no call
exists in the source. These are only an inline interface type in a field and
in a parameter, and the free functions Read and Close are never called. Both
edges should not exist.
