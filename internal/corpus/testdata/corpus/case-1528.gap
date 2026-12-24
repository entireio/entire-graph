Ruby `class Kid < Base` has no EXTENDS/INHERITS edge Kid -> Base (only
INHERITS Kid -> Shape for the include appears), `Base.new` yields no
CONSTRUCTS edge, and the bare call `go` in Kid.run has no CALLS edge to the
inherited Base.go. Correct output would include these.
