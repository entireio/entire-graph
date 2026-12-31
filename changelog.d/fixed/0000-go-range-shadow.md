Go range variables in the opt-in resolver now shadow package imports even
when a multi-result call supplied the collection. The Go language revision
invalidates cached external calls through those variables.
