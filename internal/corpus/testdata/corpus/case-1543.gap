Java: CALLS Foo.close -> Foo.go is emitted, but both methods have empty bodies
on one line and close() never calls go(). This is a spurious edge; it should
not appear.
