U declares a field Pause (an Action), so Pause() inside U.Go invokes the
delegate field, yet the output has CALLS U.Go -> Handle.Pause. V.Go calls
Pause() with no such member in V, and the output binds it to Own.Pause, an
unrelated class's method. Only Own.Go -> Own.Pause is correct.
