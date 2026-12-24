The local variable `let e = Engine()` inside `viaLocal` is emitted as a field
symbol `P.viaLocal.e` (kind field, contained in the method), and it is given
CALLS edges, including `P.viaLocal.e -> P.viaLocal` and `e -> Engine.play`,
plus a CONSTRUCTS edge. A local is not a field and cannot be a caller, and `e`
calling its own enclosing method is nonsense. Correct output would have no
symbol for the local and only `P.viaLocal` as the caller.

check: shows symbol Swift:Use.swift:field:P.viaLocal.e 
check: shows CALLS Swift:Use.swift:field:P.viaLocal.e -> Swift:Use.swift:method:P.viaLocal
