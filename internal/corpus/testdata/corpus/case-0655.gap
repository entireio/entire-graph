J.java's jm() and jstat() have empty bodies, but the output has CALLS J.jm ->
J.jstat and CALLS J.jstat -> J.jm. There are no calls between them; these
edges should not exist (the Kotlin useJ edges are correct).

check: shows CALLS Java:J.java:method:J.jm -> Java:J.java:method:J.jstat
check: shows CALLS Java:J.java:method:J.jstat -> Java:J.java:method:J.jm
