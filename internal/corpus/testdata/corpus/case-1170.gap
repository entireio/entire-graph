The interface methods Authority.inspect and Authority.redeem are not emitted
as symbols, although the interface properties are. The calls
authority.inspect(), deps.authority.redeem() and a.inspect() therefore have no
targets.
