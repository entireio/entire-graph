In Use.go, `new WithCtor(1)` and `new WithCtor(2)` construct WithCtor, whose
class is defined in WithCtor.java. Only CONSTRUCTS Use.go -> Plain is emitted;
there is no CONSTRUCTS Use.go -> WithCtor (or its constructor).

check: lacks CONSTRUCTS Java:Use.java:method:Use.go -> Java:WithCtor.java:class:WithCtor
