In U.Go, Delegate(t) calls the field U.Delegate (an Action<int> delegate), not
a method. The output has CALLS Go -> Far.Delegate, which binds to an unrelated
method of a class in another file; the edge should not exist.

check: shows CALLS C#:A.cs:method:U.Go -> C#:B.cs:method:Far.Delegate
