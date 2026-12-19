"""Insert the Rust structural indexes into the real provider's ordered reducer."""


def patch(files):
    path = "internal/sem/nested_containers.go"
    old = "func lexicalEntityParents("
    assert files[path].count(old) == 1
    files[path] = files[path].replace(old, "func goLexicalEntityParents(")
    path = "internal/sem/provider.go"
    text = files[path]
    start = text.index("func forEachRelation(")
    end = text.index("\n}", start)
    body = text[start:end]
    edits = (
        ("typeLikeByShortName := map[string][]*SymbolRecord{}",
         "native := newRustStructure()\n\tdefer native.close()"),
        ("typeLikeByShortName[symbol.Name] = append(typeLikeByShortName[symbol.Name], symbol)",
         "native.addType(symbol)"),
        ("resolveContainerAcrossFiles(parent, symbol.FilePath, typeLikeByShortName)",
         "native.container(parent, symbol.FilePath)"),
        ("knownFiles[file.Path] = true", "knownFiles[file.Path] = true\n\t\tnative.addFile(file.Path)"),
        ("manifestImports := buildManifestImportResolver(files, readContent, shouldStop)",
         "manifestImports := buildManifestImportResolver(files, readContent, shouldStop)\n\tnative.addPackages(manifestImports)"),
        ("resolveLocalImport(file.Path, imported, knownFiles)", "native.local(file.Path, imported)"),
        ("manifestImports.resolve(file.Path, imported)", "native.manifest(manifestImports, file.Path, imported)"),
    )
    for old, new in edits:
        if body.count(old) != 1:
            raise ValueError(f"expected exactly one provider site for {old}")
        body = body.replace(old, new)
    files[path] = text[:start] + body + text[end:]
