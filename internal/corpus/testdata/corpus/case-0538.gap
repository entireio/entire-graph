In U.Go, Delegate(t) and Pause() call the fields U.Delegate and U.Pause
(Action delegates), not methods. The output has CALLS Go -> Handle.Pause
(exact) and CALLS Go -> Far.Delegate, both of which bind to unrelated methods
of other classes; neither edge should exist.

check: shows CALLS C#:A.cs:method:U.Go -> C#:A.cs:method:Handle.Pause
check: shows CALLS C#:A.cs:method:U.Go -> C#:B.cs:method:Far.Delegate
