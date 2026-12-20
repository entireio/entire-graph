"""Conservative JS route gates for the standalone-vs-production control.

Only transform the temporary provider.go source. The public emit loops,
name resolution, route composition, constants and full regexes stay in Go.
"""


def _once(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"Expected one occurrence of {old!r}")
    return source.replace(old, new)


def routes(s: str) -> str:
    # Hoist the actual regexp, preserving every capture. The probe only
    # requires the literal dot + verb + opening parenthesis, including the
    # case folding and whitespace accepted in the existing regexp.
    start = s.index("func jsRouterRoutes(")
    decl = s.index("\tjsHandlerExpr :=", start)
    end = s.index("\tprefixes :=", decl)
    expressions = s[decl:end].replace("\tjsHandlerExpr :=", "const jsHandlerExpr =")
    expressions = expressions.replace("\tre :=", "var jsRouterRoutesRE =")
    s = s[:start] + expressions + r'''
var jsRouterVerbProbe = regexp.MustCompile(`\.(?i:get|post|put|patch|delete|head|options)\s*\(`)
var jsRouterRegisterProbe = regexp.MustCompile(`\.(?i:register)\s*\(`)

''' + s[start:decl] + '\tre := jsRouterRoutesRE\n' + s[end:]

    # A direct handler must appear in a router verb call. A composed
    # literal needs a mount first. All JS mount regexes require .use or
    # .route with literal lower-case spelling.
    direct = s.index("func jsDirectRouteRelations(")
    at = s.index("\t\thandlers := map[string]SymbolRecord{}", direct)
    s = s[:at] + '\t\tif !jsRouterVerbProbe.MatchString(content) { continue }\n' + s[at:]
    s = _once(s, """\tmounts := jsRouterMounts(block, constants)
\troutes := jsRouterRoutes(block, constants)
\tif len(mounts) == 0 || len(routes) == 0 {""", """\tif !strings.Contains(block, ".use") && !strings.Contains(block, ".route") {return nil}
\tmounts := jsRouterMounts(block, constants)
\tif len(mounts) == 0 { return nil }
\troutes := jsRouterRoutes(block, constants)
\tif len(routes) == 0 {""")
    s = _once(s, "if !routingCallRe.MatchString(line) || httpClientRe.MatchString(line) {",
              "if !strings.Contains(line, \"(\") || !routingCallRe.MatchString(line) || httpClientRe.MatchString(line) {")

    # Read each JS file once, in exactly the original order. Keep the
    # source only for possible route targets. A Fastify plugin block is a
    # contiguous slice of lines, so its verb + '(' must also occur in the
    # full source, even if its route prefixes differ from file-level ones.
    cross = s.index("func crossFileExpressRouterRelations(")
    first = s.index("\tfor _, file := range files {", cross)
    symbols = s.index("\t\tfor _, symbol := range recordsByFile[file.Path]", first)
    read = s.index("\t\tcontent, ok := readContent(file.Path)", symbols)
    tail = s.index("\tvar relations []expressRouteRelation", read)
    # Reuse the production handler index construction unchanged. Run the
    # expensive full-file or per-symbol extraction only when its respective
    # join actually requests the data for that target.
    build_index = s[symbols:read].replace("file.Path", "path")
    s = s[:first] + "\trouteSources := map[string]string{}\n" + s[first:symbols] + r'''
        content, ok := readContent(file.Path)
        if !ok {continue}
        if jsRouterVerbProbe.MatchString(content) {
            routeSources[file.Path] = content
        }
        express := strings.Contains(content, ".use") || strings.Contains(content, ".route")
        fastify := jsRouterRegisterProbe.MatchString(content)
        if !express && !fastify {continue}
        constants := staticStringConstants(content)
        if express {mountsByFile[file.Path] = jsRouterMounts(content, constants)}
        if fastify {pluginMountsByFile[file.Path] = jsFastifyPluginMounts(content, constants)}
        if len(mountsByFile[file.Path])+len(pluginMountsByFile[file.Path]) != 0 {
            importBindingsByFile[file.Path] = importedJavaScriptBindings(content)
        }
    }
    prepareRoutes := func(path string, plugin bool) {
        content, ok := routeSources[path]
        if !ok {return}
        if _, ready := defaultExportsByFile[path]; !ready {
''' + build_index + r'''
            defaultExportsByFile[path] = javascriptDefaultExportName(content)
        }
        if plugin {
            if _, ready := pluginRoutesByFile[path]; !ready {
                pluginRoutesByFile[path] = jsFastifyPluginRoutes(content, staticStringConstants(content), recordsByFile[path])
            }
        } else if _, ready := routesByFile[path]; !ready {
            routesByFile[path] = jsRouterRoutes(content, staticStringConstants(content))
        }
    }
''' + s[tail:]
    end = s.index("func javascriptDefaultExportName(", cross)
    body = s[cross:end]
    for needle, call in [
        ("for _, route := range routesByFile[file.Path] {", "prepareRoutes(file.Path, false)"),
        ("routeReceiver := binding.Imported", "prepareRoutes(routeFile, false)"),
        ("pluginName := binding.Imported", "prepareRoutes(routeFile, true)"),
    ]:
        body = _once(body, needle, call + "\n" + needle)
    return s[:cross] + body + s[end:]
