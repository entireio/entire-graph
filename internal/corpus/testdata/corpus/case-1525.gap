Java overload resolution is wrong: put2 calls store.save(x, 2) and param calls
p.save("b", 3), but both resolve to the one-argument save(String)
(#sig:ca6af...) rather than save(String, int) (#sig:689ed...). Also render(s,
1) inside render(String) has no CALLS edge to the two-argument render
overload.

check: shows CALLS Java:Svc.java:method:Svc.put2 -> Java:Store.java:method:Store.save#sig:ca6af543e3a712ed
check: shows CALLS Java:Svc.java:method:Svc.param -> Java:Store.java:method:Store.save#sig:ca6af543e3a712ed
check: lacks CALLS Java:Svc.java:method:Svc.render#sig:48ea42459de3127e -> Java:Svc.java:method:Svc.render#sig:c5b17a0f4fb62f2b
