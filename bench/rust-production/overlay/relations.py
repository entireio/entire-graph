"""Replace production declaration selection. Preserve the Go code for tests."""


def patch(files):
    path = "internal/sem/provider.go"
    for name in ("resolveCallTargetsWithRawImportDeclarations", "resolveImportedCallTargets",
                 "resolveUniqueRawImportedCallTarget"):
        marker = "func " + name + "("
        assert files[path].count(marker) == 1
        files[path] = files[path].replace(marker, "func go" + name[0].upper() + name[1:] + "(")
    # Keep the reference implementation completely on the Go path.
    start = files[path].index("func goResolveCallTargetsWithRawImportDeclarations(")
    end = files[path].index("\n}", start)
    body = files[path][start:end].replace("resolveImportedCallTargets(", "goResolveImportedCallTargets(")
    body = body.replace("resolveUniqueRawImportedCallTarget(", "goResolveUniqueRawImportedCallTarget(")
    files[path] = files[path][:start] + body + files[path][end:]
    for name, file in (("callLikeIdentifiers", "provider.go"), ("jsCallableArgumentIdentifiers", "call_scanners.go")):
        path = "internal/sem/" + file
        marker = "func " + name + "("
        assert files[path].count(marker) == 1
        files[path] = files[path].replace(marker, "func go" + name[0].upper() + name[1:] + "(")
