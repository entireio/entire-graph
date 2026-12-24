In Use.java, go() does `new WithCtor(1)` and `new WithCtor(2)` where WithCtor
is a class (with a constructor) in WithCtor.java, but only CONSTRUCTS go ->
Plain is emitted. There is no CONSTRUCTS edge to WithCtor, whereas the
equivalent C# class with a constructor does get one. Correct output would add
CONSTRUCTS go -> WithCtor.
