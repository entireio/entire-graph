use crate::model::*;
use std::collections::HashMap;

type Label = fn(&str) -> Option<(Option<&str>, &str)>;
type Finish = fn(&[Entity], &mut [Symbol], &HashMap<usize, usize>, &mut HashMap<usize, SharedText>);
type Aliases = fn(&File, &Entity, &str, Option<&Symbol>) -> Vec<String>;

// These decisions act before a published ID is frozen. They also control
// the lookup keys projected from the very same declarations.
#[derive(Default)]
pub(crate) struct Rules {
    namespaces: bool,
    nested_namespaces: bool,
    hash_declarations: bool,
    headings: bool,
    byte_owners: bool,
    view_name: bool,
    literal: Option<fn(&str) -> bool>,
    label: Option<Label>,
    omit_locals: bool,
    property_accessors: bool,
    selectors: bool,
    aliases: Option<Aliases>,
    finish: Option<Finish>,
    pub(crate) fold_names: bool,
    pub(crate) partial_types: bool,
}

include!(concat!(env!("OUT_DIR"), "/symbol_rules.rs"));

pub(crate) fn parent(qualified: &str) -> Option<&str> {
    qualified
        .rsplit_once('.')
        .map(|s| s.0)
        .filter(|s| !s.is_empty())
}

pub(crate) fn type_like(kind: &str) -> bool {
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

pub fn records(key: &str, file: &File, mut entities: Vec<Entity>) -> Vec<Symbol> {
    let policy = rules(&file.language);
    let namespace_file = policy.namespaces && entities.iter().any(|e| e.kind == "namespace");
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
        if defs > 1 || e.bodyless && (defs + decls > 1 || policy.hash_declarations) {
            id.push_str("#sig:");
            // Rendered Markdown titles preserve multiple spaces for links.
            // Compound IDs still use their normalized signature.
            let digest = if policy.headings && e.kind == "section" {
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
        let hdl = policy.byte_owners;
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
            && !(policy.omit_locals && e.local)
            // Lua tables own only proven members. A same-line child can
            // sort before its parent, so handle lexical nesting after IDs.
            && !(policy.finish.is_some() && matches!(e.kind.as_str(), "module" | "function"))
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
        } else if let Some((parent, label)) = policy.label.and_then(|split| split(&e.name)) {
            (parent.and_then(|p| names.get(p).copied()), label)
        } else if policy.view_name && e.kind == "document" {
            // Keep the inventory compound ID and display the view name,
            // including literal dots preceding the compound extension.
            let view = e.name.rsplit_once('.').map_or(&*e.name, |(view, _)| view);
            (lexical, view)
        } else if (e.kind == "task" && crate::gradle::build(path))
            || policy.literal.is_some_and(|accept| accept(&e.kind))
            || lang == "Go Module"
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
                    || policy.nested_namespaces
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
                (_, Some(p)) if policy.fold_names => pascal_names.get(&p.to_lowercase()).copied(),
                // A MATLAB property accessor `Class.get.Name` is a method of
                // `Class`, also beside a method named `get`.
                (_, Some(p))
                    if policy.property_accessors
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
            let name = e.name.rsplit('.').next().unwrap_or_default();
            // An Objective-C method is qualified by its full selector and
            // named by its first part, so `moveLayout` finds every selector
            // that starts with it.
            let name = if e.kind == "method"
                && (policy.selectors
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
        let aliases = policy.aliases.map_or_else(Vec::new, |aliases| {
            aliases(file, e, name, owner.map(|j| &out[j]))
        });
        if policy.fold_names {
            pascal_names.insert(e.name.to_lowercase(), i);
        } else if policy.finish.is_some() && e.kind == "module" {
            lua_tables.insert(e.source_end_byte, i);
        } else if !dependency {
            names.insert(&e.name, i);
        }
        out.push(Symbol {
            id,
            kind: kinds
                .entry(e.kind.as_str())
                .or_insert_with(|| e.kind.as_str().into())
                .clone(),
            name: name.into(),
            aliases: aliases.into_boxed_slice(),
            file_path: file_path.clone(),
            start_line: e.start_line,
            end_line: e.end_line,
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
            test_marker: e.test_marker,
            recovered: e.recovered,
            ..Default::default()
        });
    }
    // Names must stay in the entities until the last borrowed lookup above.
    // Transfer the original allocations now, before Lua finishes ownership.
    for (symbol, entity) in out.iter_mut().zip(&mut entities) {
        symbol.qualified_name = std::mem::take(&mut entity.name);
        // Display control characters safely, after hashing the original signature.
        symbol.signature = match crate::syntax::secrets::neutralize_controls(&entity.signature) {
            std::borrow::Cow::Borrowed(_) => std::mem::take(&mut entity.signature),
            std::borrow::Cow::Owned(text) => text,
        };
        symbol.body_hash = std::mem::take(&mut entity.body_hash).into_boxed_str();
        symbol.cpp = entity.cpp.take();
        symbol.vue = entity.vue.take();
        symbol.parameter_names = entity.parameter_names.take().map(Vec::into_boxed_slice);
        symbol.signature_types = entity.signature_types.take();
    }
    if let Some(finish) = policy.finish {
        finish(&entities, &mut out, &lua_tables, &mut containers);
    }
    if policy.omit_locals {
        // Keep local lets in the signature counts and ordinals above so
        // surviving symbols retain their compound IDs. Never index them.
        out.retain(|symbol| !symbol.local);
    }
    crate::boundaries::append(key, file, &mut out);
    out
}

pub(crate) fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |a| a.0)
}

// Count handlers across the parsed inventory before writing any symbols.
// Non-callable names never make a command binding ambiguous.
pub fn registration_aliases(inv: &mut Inventory) {
    use std::{collections::BTreeSet, sync::LazyLock};
    static HANDLER: LazyLock<crate::next::pattern::Regex> = LazyLock::new(|| {
        crate::next::pattern::Regex::new(r#""function"\s*:\s*"([A-Za-z_][A-Za-z0-9_]*)""#)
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
            let mut existing = std::mem::take(&mut s.aliases).into_vec();
            for alias in names {
                if !existing.contains(&alias) {
                    existing.push(alias);
                }
            }
            s.aliases = existing.into_boxed_slice();
        }
    }
}

pub(crate) fn emit_structure(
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
        let reason = if !rules(&f.language).headings
            && (syntax_only || parent(&s.qualified_name).is_some())
        {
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
        assert_eq!(
            records[0].aliases.as_ref(),
            ["join_view", "formatter<join_view>"]
        );
        assert_eq!(records[1].aliases, records[0].aliases);
        assert_eq!(records[1].container_id, records[0].id);
        for signature in [
            "struct formatter<T, Char>",
            "struct formatter : detail::fallback_formatter<T, Char>",
            "struct formatter<formatter>",
            "struct formatter<num",
        ] {
            let decl = Entity {
                kind: "struct".into(),
                name: "formatter".into(),
                signature: signature.into(),
                ..Default::default()
            };
            let symbols = super::records("local/test", &file, vec![decl]);
            assert!(symbols[0].aliases.is_empty(), "{signature}");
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
        rows[1].aliases = [rows[1].aliases.to_vec(), vec!["alias".to_owned()]]
            .concat()
            .into_boxed_slice();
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

#[cfg(test)]
pub(crate) use crate::next::structural;
