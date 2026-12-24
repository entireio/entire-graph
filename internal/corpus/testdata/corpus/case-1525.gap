Java overload resolution is wrong: put2 calls store.save(x, 2) and param calls
p.save("b", 3), but both resolve to the one-argument save(String)
(#sig:ca6af...) rather than save(String, int) (#sig:689ed...). Also render(s,
1) inside render(String) has no CALLS edge to the two-argument render
overload.
