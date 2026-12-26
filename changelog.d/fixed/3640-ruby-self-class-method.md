Ruby: in the full profile, `self.class.limit` in an instance method now calls
the class method `limit` of the enclosing class or of a superclass. The call
stays unbound when a class on the way, or a module one mixes in, is outside the
repository, defines a hook such as `included`, makes a metaprogramming call,
or calls in its body anything but a core helper such as `private` or
`attr_reader`. Every such call stays unbound while any Ruby file of the
repository is not read in full (skipped, unparsed or not valid UTF-8), and one
`E_PARSE_ERROR` partial failure then names the first such file.
Ruby's identity revision rises to 2, so cached Ruby extractions are rebuilt
once with these edges.
