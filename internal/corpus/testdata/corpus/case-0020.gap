All three methods are on one line in a.java. Output has CALLS B.n -> B.p, B.p
-> A.m and B.p -> B.n. B.p has an empty body and calls nothing, and B.n only
calls m(). Correct output would only have CALLS B.n -> A.m.

check: shows CALLS Java:a.java:method:B.n -> Java:a.java:method:B.p
check: shows CALLS Java:a.java:method:B.p -> Java:a.java:method:A.m
check: shows CALLS Java:a.java:method:B.p -> Java:a.java:method:B.n
