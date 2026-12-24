Calls using non-ASCII identifiers are not resolved. `İkinci` calls `İslemYap`
in Python, `Çağır` calls `İslemYap` and `Ctl` calls `Çağır` in Go, and
`straße` calls `İçerik` in JavaScript, all with no CALLS edges. Only the
ASCII-named `ascii_ctl -> caller` is recorded. The other same-file calls
should resolve as well.
