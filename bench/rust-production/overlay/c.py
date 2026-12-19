"""Use the Rust fast C/C++ scanner. Retain the Go version for differential tests."""


def patch(files):
    path = "internal/sem/parser.go"
    exact = "func fastCFamilyEntities(path, content, language string, stop func() bool) []Entity {"
    assert files[path].count(exact) == 1
    files[path] = files[path].replace(exact, exact.replace("fastCFamilyEntities", "goFastCFamilyEntities"))
