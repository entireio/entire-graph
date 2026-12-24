Foo.caller calls get!(x) and valid?(x), whose definitions Foo.get! and
Foo.valid? exist, but the output has no CALLS edges from Foo.caller. Calls to
functions whose names end in ! or ? should resolve to those definitions.
