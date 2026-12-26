In Order(String name), the call name.trim() uses the constructor parameter
name (a String) which shadows the field Name name, yet the output records
CALLS Order.Order -> Name.trim. Correct output would have no edge to Name.trim
from the constructor. The new Name(...) construction is also not recorded as
CONSTRUCTS.

check: shows CALLS Java:Order.java:method:Order.Order -> Java:Name.java:method:Name.trim
check: lacks CONSTRUCTS Java:Order.java:method:Order.Order -> Java:Name.java:class:Name
