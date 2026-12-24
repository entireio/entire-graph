`class Kid < Base` produces no EXTENDS/INHERITS Kid -> Base; only INHERITS Kid
-> Shape (from the include) appears. Also Kid.run calls `go` (inherited from
Base) and `Base.new`, but no CALLS Kid.run -> Base.go nor CONSTRUCTS edge
exists.

check: lacks INHERITS Ruby:a.rb:class:Kid -> Ruby:a.rb:class:Base
check: lacks CALLS Ruby:a.rb:method:Kid.run -> Ruby:a.rb:method:Base.go
