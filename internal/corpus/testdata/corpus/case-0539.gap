U declares a field Pause (an Action), so Pause() inside U.Go invokes the
delegate field, yet the output has CALLS U.Go -> Handle.Pause. V.Go calls
Pause() with no such member in V, and the output binds it to Own.Pause, an
unrelated class's method. Only Own.Go -> Own.Pause is correct.

check: shows CALLS C#:A.cs:method:U.Go -> C#:A.cs:method:Handle.Pause
check: shows CALLS C#:A.cs:method:V.Go -> C#:A.cs:method:Own.Pause
