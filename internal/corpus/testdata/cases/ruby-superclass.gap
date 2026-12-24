`class Kid < Base` produces no EXTENDS/INHERITS Kid -> Base; only INHERITS Kid
-> Shape (from the include) appears. Also Kid.run calls `go` (inherited from
Base) and `Base.new`, but no CALLS Kid.run -> Base.go nor CONSTRUCTS edge
exists.
