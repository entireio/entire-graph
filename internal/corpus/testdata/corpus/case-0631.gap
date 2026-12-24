main.go calls context.Background() with the standard library context imported,
but the output resolves it to other/context.go Background, a package that is
not imported. It should be an external symbol context.Background, as in the
case without the decoy package.

check: shows CALLS Go:main.go:function:main -> Go:other/context.go:function:Background
