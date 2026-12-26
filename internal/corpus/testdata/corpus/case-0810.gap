`Use` calls `rc.Read()` and `rc.Close()` on a `ReadCloser` that embeds
`Reader`, but only a CALLS edge to `ReadCloser.Close` is recorded. The call to
`Read` (declared via the embedded `Reader`) has no edge, and `Full` (which has
both Read and Close) has no IMPLEMENTS edge to `ReadCloser`, only to `Reader`.
The equivalent flat-interface case does show both.

check: lacks CALLS Go:d.go:function:Use -> Go:d.go:method:Reader.Read
check: lacks IMPLEMENTS Go:d.go:type:Full -> Go:d.go:type:ReadCloser
