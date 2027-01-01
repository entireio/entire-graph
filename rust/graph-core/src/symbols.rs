use crate::model::*;
use std::collections::HashMap;

fn parent(qualified: &str) -> Option<&str> {
    qualified
        .rsplit_once('.')
        .map(|s| s.0)
        .filter(|s| !s.is_empty())
}

fn type_like(kind: &str) -> bool {
    matches!(
        kind,
        "class"
            | "interface"
            | "struct"
            | "trait"
            | "type"
            | "enum"
            | "record"
            | "object"
            | "protocol"
            | "union"
    )
}

// Keep the declared name and compound ID unchanged. The leading type
// argument of a C++ specialization supplies additional search aliases.
fn specialization_head<'a>(name: &str, signature: &'a str) -> Option<&'a str> {
    if name.is_empty() || !signature.contains('<') {
        return None;
    }
    let identifier = |b: u8| b == b'_' || b.is_ascii_alphanumeric();
    let offset = signature.match_indices(name).find_map(|(start, _)| {
        if start > 0 {
            let prev = signature.as_bytes()[start - 1];
            if identifier(prev) || prev == b'.' {
                return None;
            }
        }
        let end = start + name.len();
        (signature.as_bytes().get(end) == Some(&b'<')).then_some(end + 1)
    })?;
    let rest = &signature[offset..];
    let mut depth = 1;
    let end = rest.bytes().position(|b| {
        if b == b'<' {
            depth += 1
        }
        if b == b'>' {
            depth -= 1
        }
        depth == 0
    })?;
    let args = &rest[..end];
    let first = args
        .bytes()
        .position(|b| {
            match b {
                b'<' | b'(' | b'[' => depth += 1,
                b'>' | b')' | b']' => depth -= 1,
                _ => {}
            }
            b == b',' && depth == 0
        })
        .unwrap_or(args.len());
    let mut head = args[..first]
        .trim()
        .split('<')
        .next()?
        .trim_end_matches(['*', '&', '.', ' ', '\t']);
    while let Some((word, tail)) = head.split_once(' ') {
        if !matches!(
            word,
            "const" | "volatile" | "typename" | "struct" | "class" | "unsigned" | "signed"
        ) {
            break;
        }
        head = tail.trim();
    }
    let head = head.rsplit("::").next()?.trim();
    (head.len() >= 3
        && head != name
        && !head.as_bytes()[0].is_ascii_digit()
        && head.bytes().all(identifier))
    .then_some(head)
}

pub fn records(key: &str, file: &File, entities: Vec<Entity>) -> Vec<Symbol> {
    let namespace_file = matches!(file.language.as_str(), "PHP" | "C++")
        && entities.iter().any(|e| e.kind == "namespace");
    let mut counts = HashMap::<(&str, &str), [usize; 2]>::new();
    for e in &entities {
        counts.entry((&e.kind, &e.name)).or_default()[usize::from(e.bodyless)] += 1;
    }
    let mut open = Vec::<usize>::new();
    let mut out = Vec::<Symbol>::with_capacity(entities.len());
    let mut names = HashMap::<&str, usize>::new();
    let mut browser_open = Vec::new();
    let mut browser_names = HashMap::new();
    // File-local Lua tables have their own bindings. A nested function
    // with the same name must neither replace a table nor borrow its members.
    let mut lua_tables = HashMap::<usize, usize>::new();
    // Pascal folds only lookup keys. Public names, signatures and IDs
    // retain the spelling used at the declaration or implementation.
    let mut pascal_names = HashMap::<String, usize>::new();
    let mut ordinals = HashMap::<String, usize>::new();
    let file_path = SharedText::from(file.path.as_str());
    let language = SharedText::from(file.language.as_str());
    let mut kinds = HashMap::<&str, SharedText>::new();
    let mut containers = HashMap::<usize, SharedText>::new();
    for (i, e) in entities.iter().enumerate() {
        // An HTML script can be surrounded by a server-side declaration.
        // Isolate lexical and named parents while keeping file-wide IDs.
        let (open, names) = if e.ejs_browser {
            (&mut browser_open, &mut browser_names)
        } else {
            (&mut open, &mut names)
        };
        let path = &file.path;
        let lang = &file.language;
        // Avoid retaining geometric growth slack on long compound IDs.
        let mut id = String::with_capacity(
            key.len() + lang.len() + path.len() + e.kind.len() + e.name.len() + 4,
        );
        for part in [key, lang, path, &e.kind] {
            id.push_str(part);
            id.push(':');
        }
        id.push_str(&e.name);
        let [defs, decls] = counts[&(e.kind.as_str(), e.name.as_str())];
        if defs > 1
            || e.bodyless && (defs + decls > 1 || matches!(lang.as_str(), "C++" | "Objective-C++"))
        {
            id.push_str("#sig:");
            // Rendered Markdown titles preserve multiple spaces for links.
            // Compound IDs still use their normalized signature.
            let digest = if lang == "Markdown" && e.kind == "section" {
                hash(&normalize(&e.signature))
            } else {
                hash(e.id_signature.as_deref().unwrap_or(&e.signature))
            };
            id.push_str(&digest);
            let ord = ordinals.entry(id.clone()).or_default();
            *ord += 1;
            if *ord > 1 {
                id.push_str(&format!("#{}", *ord));
            }
            id.shrink_to_fit();
        }
        // Byte spans distinguish same-line sections, nested declarations
        // and HDL escaped identifiers that contain literal dots.
        let hdl = matches!(lang.as_str(), "Verilog" | "SystemVerilog");
        let mut lexical = None;
        // A manifest's dependency records sit beside its generic section
        // and setting records. Neither contains the other.
        let dependency = e.kind == crate::manifests::KIND;
        if (hdl || namespace_file) && !dependency && e.source_end_byte > 0 {
            while open.last().is_some_and(|&j| {
                let prev = &entities[j];
                // Multiple declarators share the statement's span. Only
                // compact C++ namespace segments nest at identical bounds.
                prev.source_end_byte < e.source_end_byte
                    || namespace_file
                        && prev.source_start_byte == e.source_start_byte
                        && prev.source_end_byte == e.source_end_byte
                        && !(prev.kind == "namespace" && e.kind == "namespace")
            }) {
                open.pop();
            }
            lexical = open.last().copied();
            open.push(i);
        } else if !dependency
            && !namespace_file
            && e.start_line > 0
            && e.end_line >= e.start_line
            && !(lang == "OCaml" && e.local)
            // Lua tables own only proven members. A same-line child can
            // sort before its parent, so handle lexical nesting after IDs.
            && !(lang == "Lua" && matches!(e.kind.as_str(), "module" | "function"))
        {
            while open.last().is_some_and(|&j| {
                entities[j].relation_start() > e.relation_start()
                    || entities[j].end_line < e.end_line
            }) {
                open.pop();
            }
            if open.last().is_some_and(|&j| {
                entities[j].relation_start() == e.relation_start()
                    && entities[j].end_line == e.end_line
            }) {
                open.pop();
            }
            lexical = open.last().copied();
            open.push(i);
        }
        let (owner, name) = if let Some(&owner) = file
            .powershell
            .as_ref()
            .and_then(|script| script.owners.get(i))
        {
            // Remove only the enclosing declaration's qualification. Both
            // the command itself and its parent can contain literal dots.
            let name = owner
                .and_then(|j| {
                    e.name
                        .strip_prefix(entities[j].name.as_str())?
                        .strip_prefix('.')
                })
                .unwrap_or(&e.name);
            (owner, name)
        } else if lang == "Blade" && e.kind == "document" {
            // Keep the inventory compound ID and display the view name,
            // including literal dots preceding the compound extension.
            let view = e.name.rsplit_once('.').map_or(&*e.name, |(view, _)| view);
            (lexical, view)
        } else if (e.kind == "task" && (crate::gradle::build(path) || lang == "Ruby"))
            || (e.kind == "test" && matches!(lang.as_str(), "Ruby" | "Zig" | "Blood"))
            || (lang == "Blood" && matches!(e.kind.as_str(), "namespace" | "impl"))
            || matches!(
                lang.as_str(),
                "Go Module" | "Markdown" | "Robot Framework" | "Gherkin"
            )
            || (lang == "Common Lisp" && matches!(e.kind.as_str(), "package" | "system"))
            || dependency
        {
            // Dots in these names are literal. Preserve lexical nesting.
            (lexical, e.name.as_str())
        } else if namespace_file {
            // A PHP namespace path names one section. C++ can also open
            // a nested namespace, including the compact A::B form. An
            // earlier, closed block with the same prefix is never its owner.
            // A method inside an anonymous class can have no named
            // class prefix. Its enclosing function still owns it.
            let owner = lexical.filter(|&j| {
                e.kind != "namespace"
                    || lang == "C++"
                        && entities[j].kind == "namespace"
                        && parent(&e.name) == Some(entities[j].name.as_str())
            });
            (owner, e.name.rsplit('.').next().unwrap_or(&e.name))
        } else if hdl {
            let owner = match parent(&e.name) {
                // SystemVerilog permits definitions outside their class.
                // Escaped identifiers may contain literal dots.
                Some(p)
                    if matches!(e.kind.as_str(), "function" | "task") && !e.name.contains('\\') =>
                {
                    names
                        .get(p)
                        .copied()
                        .filter(|&j| entities[j].kind == "class")
                        .or(lexical)
                }
                _ => lexical,
            };
            let name = owner
                .and_then(|j| e.name.strip_prefix(&entities[j].name)?.strip_prefix('.'))
                .unwrap_or(&e.name);
            (owner, name)
        } else {
            let owner = match (e.lua_owner, parent(&e.name)) {
                // A same-line alias can sort before its table. Wait until
                // every table has an ID before resolving explicit owners.
                (Some(_), _) => None,
                (_, Some(p)) if lang == "Pascal" => pascal_names.get(&p.to_lowercase()).copied(),
                // A MATLAB property accessor `Class.get.Name` is a method of
                // `Class`, also beside a method named `get`.
                (_, Some(p))
                    if lang == "MATLAB"
                        && e.kind == "method"
                        && names.get(p).is_none_or(|&j| entities[j].kind != "class") =>
                {
                    p.strip_suffix(".get")
                        .or_else(|| p.strip_suffix(".set"))
                        .and_then(|class| names.get(class).copied())
                        .filter(|&j| entities[j].kind == "class")
                }
                (_, Some(p)) => names.get(p).copied(),
                (_, None) => lexical,
            };
            let name = e.name.rsplit('.').next().unwrap();
            // An Objective-C method is qualified by its full selector and
            // named by its first part, so `moveLayout` finds every selector
            // that starts with it.
            let name = if e.kind == "method"
                && (lang == "Objective-C"
                    || file
                        .objcpp
                        .as_ref()
                        .is_some_and(|facts| facts.objc_starts.contains(&e.source_start_byte)))
            {
                name.split(':')
                    .next()
                    .filter(|first| !first.is_empty())
                    .unwrap_or(name)
            } else {
                name
            };
            (owner, name)
        };
        let container_id = owner
            .map(|j| {
                containers
                    .entry(j)
                    .or_insert_with(|| out[j].id.as_str().into())
                    .clone()
            })
            .unwrap_or_default();
        let aliases = if !matches!(lang.as_str(), "C" | "C++") {
            Vec::new()
        } else if lang == "C++"
            && e.kind == "function"
            && crate::syntax::dialect::kernels::entry_point(&file.path, &e.signature)
        {
            // A searchable entry point without changing the function's kind or ID.
            vec![format!("kernel:{}", e.name)]
        } else if type_like(&e.kind) {
            specialization_head(name, &e.signature)
                .map(|head| vec![head.to_owned(), format!("{name}<{head}>")])
                .unwrap_or_default()
        } else {
            owner
                .filter(|&j| type_like(&out[j].kind))
                .map(|j| out[j].aliases.clone())
                .unwrap_or_default()
        };
        if lang == "Pascal" {
            pascal_names.insert(e.name.to_lowercase(), i);
        } else if lang == "Lua" && e.kind == "module" {
            lua_tables.insert(e.source_end_byte, i);
        } else if !dependency {
            names.insert(&e.name, i);
        }
        out.push(Symbol {
            cpp: e.cpp.clone(),
            vue: e.vue.clone(),
            id,
            kind: kinds
                .entry(e.kind.as_str())
                .or_insert_with(|| e.kind.as_str().into())
                .clone(),
            name: name.into(),
            aliases,
            qualified_name: e.name.clone(),
            file_path: file_path.clone(),
            start_line: e.start_line,
            end_line: e.end_line,
            // Shown wherever the symbol is, so prompt-steering characters are
            // neutralised; the ID digest above used the signature as written.
            signature: crate::syntax::secrets::neutralize_controls(&e.signature).into_owned(),
            body_hash: e.body_hash.as_str().into(),
            language: language.clone(),
            container_id,
            name_line: e.name_line,
            declaration_line: e.declaration_line,
            local: e.local,
            bodyless: e.bodyless,
            source_start_byte: e.source_start_byte,
            source_end_byte: e.source_end_byte,
            js_block: e.js_block.clone(),
            js_object_owner: e.js_object_owner,
            parameter_names: e.parameter_names.clone().map(Vec::into_boxed_slice),
            signature_types: e.signature_types.clone(),
            test_marker: e.test_marker,
            recovered: e.recovered,
        });
    }
    if file.language == "Lua" {
        lua_function_containers(&entities, &mut out, &lua_tables, &mut containers);
    }
    if file.language == "OCaml" {
        // Keep local lets in the signature counts and ordinals above so
        // surviving symbols retain their compound IDs. Never index them.
        out.retain(|symbol| !symbol.local);
    }
    crate::boundaries::append(key, file, &mut out);
    out
}

// Walk just the function spans in source order. Preserve symbol order,
// duplicate ordinals and explicit table ownership.
fn lua_function_containers(
    entities: &[Entity],
    symbols: &mut [Symbol],
    tables: &HashMap<usize, usize>,
    containers: &mut HashMap<usize, SharedText>,
) {
    let mut functions: Vec<_> = (0..symbols.len())
        .filter(|&i| symbols[i].kind == "function")
        .collect();
    functions.sort_unstable_by_key(|&i| symbols[i].source_start_byte);
    let mut open = Vec::<usize>::new();
    for i in functions {
        while open.last().is_some_and(|&j| {
            symbols[j].source_start_byte >= symbols[i].source_start_byte
                || symbols[j].source_end_byte <= symbols[i].source_end_byte
        }) {
            open.pop();
        }
        let owner = match entities[i].lua_owner {
            Some(at) => tables.get(&at),
            None if parent(&symbols[i].qualified_name).is_none()
                && symbols[i].container_id.is_empty() =>
            {
                open.last()
            }
            None => None,
        };
        if let Some(&j) = owner {
            symbols[i].container_id = containers
                .entry(j)
                .or_insert_with(|| symbols[j].id.as_str().into())
                .clone();
        }
        open.push(i);
    }
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |a| a.0)
}

// Count handlers across the parsed inventory before writing any symbols.
// Non-callable names never make a command binding ambiguous.
pub fn registration_aliases(inv: &mut Inventory) {
    use std::{collections::BTreeSet, sync::LazyLock};
    static HANDLER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#""function"\s*:\s*"([A-Za-z_][A-Za-z0-9_]*)""#).unwrap()
    });
    let mut aliases = HashMap::<String, BTreeSet<String>>::new();
    for file in &inv.files {
        let Some((dir, name)) = file.path.rsplit_once('/') else {
            continue;
        };
        if dir.rsplit('/').next() != Some("commands") {
            continue;
        }
        let Some(alias) = name.strip_suffix(".json") else {
            continue;
        };
        if let Some(c) = HANDLER.captures(&String::from_utf8_lossy(&file.content)) {
            aliases
                .entry(c[1].to_owned())
                .or_default()
                .insert(alias.to_owned());
        }
    }
    if aliases.is_empty() {
        return;
    }
    let mut unique = HashMap::<String, Option<&mut Symbol>>::new();
    for s in inv.files.iter_mut().flat_map(|f| &mut f.symbols) {
        if matches!(
            s.kind.as_str(),
            "function"
                | "method"
                | "constructor"
                | "procedure"
                | "subroutine"
                | "macro"
                | "closure"
                | "lambda"
        ) && aliases.contains_key(&s.name)
        {
            unique
                .entry(s.name.clone())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(s));
        }
    }
    for (name, names) in aliases {
        if let Some(Some(s)) = unique.remove(&name) {
            for alias in names {
                if !s.aliases.contains(&alias) {
                    s.aliases.push(alias);
                }
            }
        }
    }
}

fn emit_structure(
    f: &File,
    s: &Symbol,
    container: &str,
    scope: &str,
    syntax_only: bool,
    emit: &mut dyn FnMut(Relation),
) {
    emit(Relation {
        from_id: f.id.clone(),
        to_id: s.id.clone(),
        kind: "DEFINES".into(),
        confidence: 1.0,
        reason: "symbol parsed from file".into(),
        relation_scope: "file".into(),
        resolution: "exact".into(),
        target_kind: "symbol".into(),
        ..Default::default()
    });
    if !container.is_empty() {
        let reason =
            if f.language != "Markdown" && (syntax_only || parent(&s.qualified_name).is_some()) {
                "symbol qualified name is nested in container"
            } else {
                "symbol is lexically nested in container"
            };
        emit(Relation {
            from_id: container.into(),
            to_id: s.id.clone(),
            kind: "CONTAINS".into(),
            confidence: 1.0,
            reason: reason.into(),
            relation_scope: scope.into(),
            resolution: "exact".into(),
            target_kind: "symbol".into(),
            ..Default::default()
        });
    }
}

// Syntax-only uses exactly the container present in the emitted symbol.
// Receiver and partial-type resolution belong to the richer profiles.
pub(crate) fn syntax_only(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    for f in &inv.files {
        for s in &f.symbols {
            emit_structure(f, s, &s.container_id, "file", true, emit);
        }
    }
}

/// Relate the symbols to what holds and types them. Returns the Rust files
/// read on the way, for the call passes.
pub(crate) fn structural(
    inv: &mut Inventory,
    emit: &mut dyn FnMut(Relation),
) -> crate::edges::rust_world::Parsed {
    // Resolve only after public symbol records are emitted. Keep per-file
    // references by index until we're ready to write back the container IDs.
    let mut types = HashMap::<&str, Vec<&Symbol>>::new();
    let mut pascal_types = HashMap::<String, Vec<&Symbol>>::new();
    let mut partials = HashMap::new();
    let mut anchors = HashMap::new();
    for s in inv.files.iter().flat_map(|f| &f.symbols) {
        if type_like(&s.kind) {
            if s.language == "Pascal" {
                pascal_types
                    .entry(s.name.to_lowercase())
                    .or_default()
                    .push(s);
            } else {
                types.entry(&s.name).or_default().push(s);
            }
            if inv.full
                && matches!(s.language.as_str(), "C#" | "F#")
                && s.signature
                    .split_whitespace()
                    .any(|token| token == "partial")
            {
                let key = (&s.language, &s.kind, &s.qualified_name);
                partials.insert(s.id.as_str(), key);
                let anchor = anchors.entry(key).or_insert(s);
                if (&s.file_path, s.start_line) < (&anchor.file_path, anchor.start_line) {
                    *anchor = s;
                }
            }
        }
    }
    // A Rust `impl` can sit in another file than its type. Where several
    // types share the name, its path tells which one it is.
    let shared = |s: &Symbol| {
        s.language == "Rust"
            && s.kind == "method"
            && s.container_id.is_empty()
            && parent(&s.qualified_name)
                .and_then(|p| types.get(p))
                .is_some_and(|bucket| bucket.len() > 1)
    };
    let ambiguous: Vec<_> = inv
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.language == "Rust" && !f.skip)
        .flat_map(|(fi, f)| {
            let symbols = f.symbols.iter().enumerate();
            symbols
                .filter(|(_, s)| shared(s))
                .map(move |(si, _)| (fi, si))
        })
        .collect();
    let mut parsed = Default::default();
    let owners = if ambiguous.is_empty() {
        HashMap::new()
    } else {
        crate::edges::rust_world::owners(inv, &ambiguous, &mut parsed)
    };
    let mut updates = Vec::new();
    let mut resolved = HashMap::<&str, SharedText>::new();
    let mut shared_id = |id| {
        resolved
            .entry(id)
            .or_insert_with(|| SharedText::from(id))
            .clone()
    };
    for (fi, f) in inv.files.iter().enumerate() {
        for (si, s) in f.symbols.iter().enumerate() {
            let mut container = s.container_id.as_str();
            let mut scope = "file";
            if let Some(key) = partials.get(container) {
                let anchor = anchors[key];
                if anchor.id != container {
                    container = &anchor.id;
                    if anchor.file_path != s.file_path {
                        scope = "module";
                    }
                    updates.push((fi, si, shared_id(anchor.id.as_str())));
                }
            }
            if container.is_empty() && matches!(s.kind.as_str(), "method" | "field") {
                let bucket = parent(&s.qualified_name).and_then(|p| {
                    if s.language == "Pascal" {
                        pascal_types.get(&p.to_lowercase())
                    } else {
                        types.get(p)
                    }
                });
                if let Some(bucket) = bucket {
                    let owner = owners.get(&(fi, si));
                    let chosen = if let Some(&(fi, si)) = owner {
                        Some(&inv.files[fi as usize].symbols[si as usize])
                    } else if bucket.len() == 1 {
                        Some(bucket[0])
                    } else {
                        let mut local = bucket
                            .iter()
                            .copied()
                            .filter(|x| x.file_path == s.file_path);
                        let mut sibling = bucket
                            .iter()
                            .copied()
                            .filter(|x| directory(&x.file_path) == directory(&s.file_path));
                        if let Some(c) = local.next() {
                            local.next().is_none().then_some(c)
                        } else {
                            sibling.next().filter(|_| sibling.next().is_none())
                        }
                    };
                    if let Some(c) = chosen.filter(|c| c.id != s.id) {
                        container = &c.id;
                        if c.file_path != s.file_path {
                            scope = "module"
                        }
                        updates.push((fi, si, shared_id(c.id.as_str())));
                    }
                }
            }
            emit_structure(f, s, container, scope, false, emit);
            if !container.is_empty() && s.kind == "tool" {
                emit(Relation {
                    from_id: container.to_owned(),
                    to_id: s.id.clone(),
                    kind: "HANDLES_TOOL".into(),
                    evidence: vec![Evidence::symbol("symbol_body", s, &s.qualified_name)],
                    confidence: 0.85,
                    reason: "tool boundary inferred from handler symbol body".into(),
                    relation_scope: "file".into(),
                    resolution: "pattern".into(),
                    target_kind: "symbol".into(),
                    ..Default::default()
                });
            }
        }
    }
    drop(types);
    drop(pascal_types);
    drop(resolved);
    for (fi, si, id) in updates {
        inv.files[fi].symbols[si].container_id = id;
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpp_specialization_aliases_do_not_rekey_the_container_or_its_members() {
        let file = File {
            language: "C".into(),
            path: "fmt.h".into(),
            ..Default::default()
        };
        let class = Entity {
            kind: "struct".into(),
            name: "formatter".into(),
            signature: "struct formatter<const detail::join_view<It, Char>&, Char> {".into(),
            start_line: 1,
            end_line: 8,
            ..Default::default()
        };
        let member = Entity {
            kind: "method".into(),
            name: "formatter.parse".into(),
            start_line: 2,
            end_line: 4,
            ..Default::default()
        };
        let records = records("local/test", &file, vec![class, member]);
        assert_eq!(records[0].id, "local/test:C:fmt.h:struct:formatter");
        assert_eq!(records[0].aliases, ["join_view", "formatter<join_view>"]);
        assert_eq!(records[1].aliases, records[0].aliases);
        assert_eq!(records[1].container_id, records[0].id);
        for signature in [
            "struct formatter<T, Char>",
            "struct formatter : detail::fallback_formatter<T, Char>",
            "struct formatter<formatter>",
            "struct formatter<num",
        ] {
            assert!(specialization_head("formatter", signature).is_none());
        }
    }

    #[test]
    fn shares_file_and_parent_strings_without_changing_symbol_bytes() {
        let file = File {
            language: "Go".into(),
            path: "pkg/a.go".into(),
            ..Default::default()
        };
        let entity = |kind: &str, name: &str| Entity {
            kind: kind.into(),
            name: name.into(),
            body_hash: "hash".into(),
            ..Default::default()
        };
        let mut rows = records(
            "repo",
            &file,
            vec![
                entity("struct", "A"),
                entity("field", "A.x"),
                entity("field", "A.y"),
            ],
        );
        let (x, y) = (&rows[1], &rows[2]);
        for (a, b) in [
            (&x.file_path, &y.file_path),
            (&x.kind, &y.kind),
            (&x.language, &y.language),
            (&x.container_id, &y.container_id),
        ] {
            assert!(!a.is_empty());
            assert!(std::ptr::eq(a.as_str(), b.as_str()));
        }
        assert_eq!(
            serde_json::to_string(&rows[0]).unwrap(),
            r#"{"record_type":"symbol","id":"repo:Go:pkg/a.go:struct:A","stable_id_version":"compound-v1","kind":"struct","name":"A","qualified_name":"A","file_path":"pkg/a.go","start_line":0,"end_line":0,"signature":"","body_hash":"hash","language":"Go"}"#
        );
        rows[1].aliases.push("alias".to_owned());
        assert_eq!(
            serde_json::to_string(&rows[1]).unwrap(),
            r#"{"record_type":"symbol","id":"repo:Go:pkg/a.go:field:A.x","stable_id_version":"compound-v1","kind":"field","name":"x","qualified_name":"A.x","file_path":"pkg/a.go","start_line":0,"end_line":0,"signature":"","body_hash":"hash","language":"Go","container_id":"repo:Go:pkg/a.go:struct:A","aliases":["alias"]}"#
        );
        rows[1].release_wire_fields();
        assert!(rows[1].body_hash.is_empty() && rows[1].aliases.is_empty());
        assert_eq!(rows[1].container_id, rows[0].id);
    }

    #[test]
    fn overloads_and_nested() {
        let file = File {
            language: "TypeScript".into(),
            path: "a.ts".into(),
            ..Default::default()
        };
        let mut e = Entity {
            kind: "function".into(),
            name: "fn".into(),
            start_line: 1,
            end_line: 1,
            bodyless: true,
            ..Default::default()
        };
        let first = e.clone();
        e.bodyless = false;
        e.end_line = 10;
        let inner = Entity {
            name: "inside".into(),
            start_line: 2,
            end_line: 3,
            ..e.clone()
        };
        let out = records("local/test", &file, vec![first, e, inner]);
        assert!(out[0].id.ends_with("#sig:e3b0c44298fc1c14"));
        assert_eq!(out[1].id, "local/test:TypeScript:a.ts:function:fn");
        assert_eq!(out[2].container_id, out[1].id);
    }
}
