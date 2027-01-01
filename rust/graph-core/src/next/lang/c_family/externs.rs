use super::*;

impl<'a> Index<'a> {
    // Extern variables can be outside any recorded declaration. Use their
    // source offsets to distinguish reopened C++ namespace blocks.
    pub(in crate::edges::full_calls) fn cpp_namespace(&self, path: &str, offset: usize) -> &str {
        let Some(scopes) = self.cpp_namespaces.get(path) else {
            return "";
        };
        let count = scopes.partition_point(|(pos, _)| *pos <= offset);
        scopes[..count].last().map_or("", |(_, name)| name)
    }

    // Resolve extern declarations from the translation unit and directly
    // included local headers. A plain .h with just an extern may be C.
    pub(super) fn cpp_externs(&mut self, inv: &'a Inventory) {
        fn record(vars: &mut HashMap<String, String>, key: String, ty: &str) {
            let value = vars.entry(key).or_insert_with(|| ty.to_owned());
            // Preserve ambiguity so it cannot fall back to an outer scope.
            if value != ty {
                value.clear();
            }
        }

        let mut declared = HashMap::new();
        let mut includes = Vec::new();
        let tokens = re!(r"(?mx)
            \bnamespace\b\s*((?:\w+(?:\s*::\s*\w+)*)?)\s*\{
            |\bextern\s+(?:const\s+)?([A-Z]\w*)\s+[*&]?\s*(\w+)\s*;
            |\bextern\s*\{
            |^[\x20\t]*\#[\x20\t]*include\b
            |[{}]");
        'files: for file in inv
            .files
            .iter()
            .filter(|f| matches!(f.language.as_str(), "C++" | "C"))
        {
            let source = String::from_utf8_lossy(&file.content);
            if !source.contains("extern") && !source.contains("include") {
                continue;
            }
            let masked = resolver::masked(&source);
            let mut vars = HashMap::new();
            let mut local_includes = Vec::new();
            let mut scope = String::new();
            let mut scopes = Vec::new();
            let mut braces = Vec::new();
            let mut local_depth = 0;
            for c in tokens.captures_iter(&masked) {
                let Some(token) = c.get(0) else {
                    continue;
                };
                if let Some(namespace) = c.get(1) {
                    // Bound cloned paths even for malformed deeply nested
                    // input. Discard partial facts rather than leaking scope.
                    let segment = if namespace.is_empty() {
                        "<anonymous>"
                    } else {
                        namespace.as_str()
                    };
                    if braces.len() >= 64 || scope.len() + segment.len() + 2 > 1024 {
                        continue 'files;
                    }
                    braces.push(Some(scope.len()));
                    for part in segment.split("::") {
                        scope.push_str(part.trim());
                        scope.push_str("::");
                    }
                    scopes.push((token.end(), scope.clone()));
                } else if token.as_str() == "{" {
                    // Function and class bodies are not file-wide declarations.
                    braces.push(None);
                    local_depth += 1;
                } else if token.as_str() == "}" {
                    match braces.pop() {
                        Some(Some(len)) if len < scope.len() => {
                            scope.truncate(len);
                            scopes.push((token.end(), scope.clone()));
                        }
                        Some(None) => local_depth -= 1,
                        _ => {}
                    }
                } else if token.as_str().ends_with('{') {
                    // A language linkage block does not introduce a scope.
                    braces.push(Some(scope.len()));
                } else if local_depth == 0 {
                    if let Some(ty) = c.get(2) {
                        record(&mut vars, format!("{scope}{}", &c[3]), ty.as_str());
                    } else if file.language == "C++" {
                        let line = source[token.start()..].lines().next().unwrap_or_default();
                        if let Some(c) = re!(r#"^\s*#\s*include\s*[<"]([^>"]+)[>"]"#).captures(line)
                        {
                            local_includes.push((
                                file.path.as_str(),
                                scope.clone(),
                                modules::clean(directory(&file.path), &c[1]),
                                c[1].to_owned(),
                            ));
                        }
                    }
                }
            }
            includes.extend(local_includes);
            if !vars.is_empty() {
                declared.insert(file.path.as_str(), vars);
            }
            if !scopes.is_empty() {
                self.cpp_namespaces.insert(&file.path, scopes);
            }
        }
        for (path, scope, relative, root) in includes {
            let Some(vars) = declared
                .get(relative.as_str())
                .or_else(|| declared.get(root.as_str()))
            else {
                continue;
            };
            let visible = self.properties.entry(path).or_default();
            for (name, ty) in vars {
                record(visible, format!("{scope}{name}"), ty);
            }
        }
        for (path, vars) in declared {
            let visible = self.properties.entry(path).or_default();
            for (name, ty) in vars {
                record(visible, name, &ty);
            }
        }
    }
}
