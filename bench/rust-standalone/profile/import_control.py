"""Go control. Keep regex captures and their original per-pattern match order."""

HELPER = r'''
// Only consider literal "import" at a possible start of an ES declaration.
// Strip the multiline flag so a failed match cannot silently scan later lines.
// Leading whitespace is irrelevant to both consumers (only groups 1 and 2
// are used). A declaration and its captures may still span multiple lines.
var jsDeclarationPatterns = [...]*regexp.Regexp{
    regexp.MustCompile(strings.TrimPrefix(importedJavaScriptNamesNamedImport.String(), "(?m)")),
    regexp.MustCompile(strings.TrimPrefix(importedJavaScriptNamesDefaultImport.String(), "(?m)")),
    regexp.MustCompile(strings.TrimPrefix(importedJavaScriptNamesNamespaceImport.String(), "(?m)")),
}

func jsDeclarationMatches(content string) (out [3][][]string) {
    var end [3]int
    for pos:=0; pos<len(content); {
        off:=strings.Index(content[pos:], "import")
        if off<0 { break }
        start:=pos+off
        pos=start+len("import")
        line:=start
        for line>0 && strings.IndexByte(" \t\r\f",content[line-1])>=0 { line-- }
        if line>0 && content[line-1]!='\n' {continue}
        for i, pattern:=range jsDeclarationPatterns {
            if start<end[i] {continue}
            if m:=pattern.FindStringSubmatch(content[start:]); m!=nil {
                out[i]=append(out[i],m)
                end[i]=start+len(m[0])
            }
        }
    }
    return out
}

// Dynamic import/require forms require the literal token followed by optional
// RE2 whitespace and '('. Preserve every production regex on positive hints.
func jsHasCall(content, token string) bool {
    for {
        offset:=strings.Index(content, token)
        if offset<0 {return false}
        content=strings.TrimLeft(content[offset+len(token):], " \t\r\n\f")
        if strings.HasPrefix(content, "(") {return true}
    }
}
'''


def imports(s: str) -> str:
    """Transform internal/sem/provider.go for this one-snapshot experiment."""
    for name in ("importedJavaScriptNames", "importedJavaScriptBindings"):
        begin = s.index("func " + name + "(")
        end = s.index("\n}", begin)
        fn = s[begin:end]
        before = "\tfor _, match := range importedJavaScriptNamesNamedImport."
        if fn.count(before) != 1:
            raise ValueError(f"{name} declaration scan changed")
        fn = fn.replace(before, "\tdeclarations := jsDeclarationMatches(content)\n" + before)
        for i, kind in enumerate(("Named", "Default", "Namespace")):
            anchor = f"importedJavaScriptNames{kind}Import.FindAllStringSubmatch(content, -1)"
            if fn.count(anchor) != 1:
                raise ValueError(f"{name} missing {anchor}")
            fn = fn.replace(anchor, f"declarations[{i}]")
        result = "bindings" if name.endswith("Bindings") else "imports"
        anchor = "\tfor _, match := range importedJavaScriptNamesRequireNamed."
        if fn.count(anchor) != 1:
            raise ValueError(f"{name} require scan changed")
        fn = fn.replace(anchor, '\tif !jsHasCall(content, "require") && !jsHasCall(content, "import") { return ' + result + ' }\n' + anchor)
        s = s[:begin] + fn + s[end:]
    return s + HELPER
