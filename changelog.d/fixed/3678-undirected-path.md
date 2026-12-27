`path --undirected` now prefers a path inside the repository when two
paths are equally short. When every shortest path goes through an external
symbol, the text output labels it and JSON sets `via_external` to `true`.
