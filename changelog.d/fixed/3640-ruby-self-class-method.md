Ruby: in the full profile, `self.class.limit` in an instance method now calls
the class method `limit` of the enclosing class or of a superclass. The call
stays unbound when a class on the way, or a module one mixes in, is outside the
repository, defines a hook such as `included`, or makes a metaprogramming call.
Ruby's identity revision rises to 2, so cached Ruby extractions are rebuilt
once with these edges.
