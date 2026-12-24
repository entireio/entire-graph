Local variable `e` in f_localVariable is emitted as a field symbol
(Caller.f_localVariable.e) that is the source of CALLS edges, including CALLS
e -> f_localVariable (its own enclosing method). The calls in b_selfPrefix
(`Self.staticTarget()`) and e_storedProperty (`engine.target()` with stored
property engine = Engine()) have no CALLS edges, though the equivalent d, f
and c cases do.
