Go: in worker.Run, max(m, it) is marked as a builtin and the package imports
nothing, yet CALLS Run -> mathx.max (name_only) is emitted. Likewise sweepRow
calls its own parameter clean(s), but CALLS sweepRow -> mathx.clean is
emitted. Correct output would have neither edge since both calls bind to a
builtin or a local parameter.

check: shows CALLS Go:worker/worker.go:function:Run -> Go:mathx/mathx.go:function:max
check: shows CALLS Go:worker/worker.go:function:sweepRow -> Go:mathx/mathx.go:function:clean
