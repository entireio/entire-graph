Calls using non-ASCII identifiers are not resolved. `İkinci` calls `İslemYap`
in Python, `Çağır` calls `İslemYap` and `Ctl` calls `Çağır` in Go, and
`straße` calls `İçerik` in JavaScript, all with no CALLS edges. Only the
ASCII-named `ascii_ctl -> caller` is recorded. The other same-file calls
should resolve as well.

check: lacks CALLS Python:islem.py:function:İkinci -> Python:islem.py:function:İslemYap
check: lacks CALLS Go:t.go:function:Ctl -> Go:t.go:function:Çağır
check: lacks CALLS JavaScript:t.js:function:straße -> JavaScript:t.js:function:İçerik
