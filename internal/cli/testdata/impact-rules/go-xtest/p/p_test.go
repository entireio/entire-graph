package p_test

var Limit = 2

// An external test package is another package: its Limit is its own.
func read() int { return Limit }
