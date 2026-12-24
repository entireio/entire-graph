Java Gen.concrete and Gen.generic only contain return t; and call nothing, yet
CALLS edges are recorded in both directions between them (concrete -> generic
and generic -> concrete). Both CALLS edges are spurious.

check: shows CALLS Java:A.java:method:Gen.concrete -> Java:A.java:method:Gen.generic
check: shows CALLS Java:A.java:method:Gen.generic -> Java:A.java:method:Gen.concrete
