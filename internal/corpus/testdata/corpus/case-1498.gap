Java: CALLS Pet.owner -> Pet.tag and CALLS Pet.tag -> Pet.owner are emitted,
but owner() is abstract with no body and tag() just returns "t"; neither calls
the other. Correct output would only contain the calls made from Use.go.

check: shows CALLS Java:Pet.java:method:Pet.owner -> Java:Pet.java:method:Pet.tag
check: shows CALLS Java:Pet.java:method:Pet.tag -> Java:Pet.java:method:Pet.owner
