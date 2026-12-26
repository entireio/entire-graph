The three overloads of Svc.build differ in arity, but User.one, User.two and
User.three all resolve to the one-argument overload
build#sig:7f180e6eb9a98f54. Calls with two and three arguments should resolve
to the matching two- and three-parameter overloads.

check: shows CALLS Java:User.java:method:User.two -> Java:Svc.java:method:Svc.build#sig:7f180e6eb9a98f54
check: shows CALLS Java:User.java:method:User.three -> Java:Svc.java:method:Svc.build#sig:7f180e6eb9a98f54
check: lacks CALLS Java:User.java:method:User.two -> Java:Svc.java:method:Svc.build#sig:04bb4d5e4170a1fa
