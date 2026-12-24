main.go imports the standard-library packages context and fmt, but the output
resolves context.Background() to the local context.go Background and
fmt.Println to fmt/fmt.go (package fmt2, not imported as fmt). These are not
the imported packages; both calls should be external symbols
context.Background and fmt.Println.

check: shows CALLS Go:main.go:function:main -> Go:context.go:function:Background
check: shows CALLS Go:main.go:function:main -> Go:fmt/fmt.go:function:Println
