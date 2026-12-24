The calls in b_selfPrefix (`Self.staticTarget()`) and e_storedProperty
(`engine.target()` with stored property engine = Engine()) have no CALLS
edges, though the equivalent d, f and c cases do.

check: lacks CALLS Swift:Sources/Demo/Engine.swift:method:Engine.b_selfPrefix -> Swift:Sources/Demo/Engine.swift:method:Engine.staticTarget
check: lacks CALLS Swift:Sources/Demo/Engine.swift:method:Caller.e_storedProperty -> Swift:Sources/Demo/Engine.swift:method:Engine.target
