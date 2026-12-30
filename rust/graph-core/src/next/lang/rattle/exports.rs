//! Follow an explicit import through one public re-export. A module must
//! exist at its declared source path. Never search the workspace by name.
use super::{rust_receivers, spelling, stem, File, HashMap, Node, Relation, Scope, Symbol};
use std::collections::HashSet;

#[path = "prelude.rs"]
mod prelude;

#[derive(Default)]
pub(super) struct Index<'a> {
    modules: HashMap<String, Option<Module<'a>>>,
    prelude: prelude::Calls<'a>,
    // Drained at the end of each file's projection.
    pending: HashMap<String, Option<usize>>,
}

struct Module<'a> {
    file: &'a str,
    root: &'a str,
    children: HashSet<String>,
    prelude: Option<String>,
    imports: HashMap<String, Option<Vec<String>>>,
    exports: HashSet<String>,
    public_types: HashSet<String>,
    functions: HashMap<String, (&'a Symbol, usize)>,
    calls: HashMap<String, Option<usize>>,
}

fn visible(n: Node, src: &[u8]) -> bool {
    n.child(b"visibility_modifier")
        .is_some_and(|v| matches!(v.text(src), b"pub" | b"pub(crate)"))
}

fn arity(n: Node) -> usize {
    n.children()
        .into_iter()
        .filter(|c| !matches!(c.ty(), b"line_comment" | b"block_comment"))
        .count()
}

fn location(file: &str) -> Option<(&str, &str)> {
    let path = stem(file)?;
    let root = if path.starts_with("src/") {
        "src"
    } else {
        let (prefix, _) = path.rsplit_once("/src/")?;
        &path[..prefix.len() + 4]
    };
    let module = match path.rsplit_once('/')?.1 {
        "lib" | "main" if path.rsplit_once('/')?.0 == root => root,
        "mod" => path.rsplit_once('/')?.0,
        _ => path,
    };
    Some((root, module))
}

impl<'a> Index<'a> {
    pub(super) fn call(
        &mut self,
        n: Node,
        src: &'a [u8],
        owner: &'a Symbol,
        scope: usize,
        function: Option<super::EnclosingFunction<'_>>,
    ) -> Option<()> {
        let mut callee = n.field(b"function")?;
        if callee.ty() == b"generic_function" {
            callee = callee.field(b"function")?;
        }
        if callee.ty() != b"identifier" {
            return None;
        }
        let count = arity(n.field(b"arguments")?);
        // Prelude calls must occur in the ordinary function body. The
        // re-export index below also observes calls outside that body.
        if let Some(body) = function
            .filter(|f| !f.in_macro)
            .and_then(|f| f.node.field(b"body"))
        {
            if n.start() >= body.start() {
                self.prelude.observe(callee, src, owner, scope, count);
            }
        }
        self.pending
            .entry(spelling(callee, src))
            .and_modify(|prev| {
                if *prev != Some(count) {
                    *prev = None
                }
            })
            .or_insert(Some(count));
        Some(())
    }

    pub(super) fn module(
        &mut self,
        file: &'a File,
        tree: Node,
        headers: &[(usize, Node)],
        scopes: &[Scope<'_>],
    ) {
        let mut calls = std::mem::take(&mut self.pending);
        self.prelude.finish_scope(scopes);
        let Some((root, path)) = location(&file.path) else {
            return;
        };
        let mut module = Module {
            root,
            file: &file.path,
            children: HashSet::new(),
            prelude: if root == path {
                prelude::language_item(tree, &file.content)
            } else {
                None
            },
            imports: HashMap::new(),
            exports: HashSet::new(),
            public_types: HashSet::new(),
            functions: HashMap::new(),
            calls: HashMap::new(),
        };
        // The Rust projection reports one external edge per target.
        // Redirect it only if every use of this spelling has one meaning.
        // An inner glob can shadow a call but cannot hide the top-level
        // module declarations that other files use to navigate this file.
        if scopes.iter().any(|s| s.wildcard_import) {
            calls.clear();
        }
        for scope in scopes.iter().skip(1) {
            for name in scope.names.keys().chain(scope.locals.keys()) {
                calls.remove(name);
            }
        }
        let src = &file.content;
        let mut declared = HashSet::new();
        let mut blocked = HashSet::new();
        let mut conditional = false;
        for item in tree.children() {
            match item.ty() {
                b"line_comment" | b"block_comment" => continue,
                b"attribute_item" => {
                    conditional |= item
                        .child(b"attribute")
                        .and_then(|a| a.child(b"identifier"))
                        .is_some_and(|a| matches!(a.text(src), b"cfg" | b"cfg_attr" | b"path"));
                    continue;
                }
                _ => (),
            }
            let guarded = std::mem::take(&mut conditional);
            if item.ty() == b"use_declaration" {
                let Some(argument) = item.field(b"argument") else {
                    continue;
                };
                let mut names = HashMap::new();
                rust_receivers::uses(argument, src, &mut names, &mut Vec::new());
                for (name, spec) in names {
                    if guarded || !declared.insert(name.clone()) {
                        blocked.insert(name);
                        continue;
                    }
                    if visible(item, src) {
                        module.exports.insert(name.clone());
                    }
                    module.imports.insert(name, spec);
                }
                continue;
            }
            let Some(name) = item.field(b"name").map(|n| spelling(n, src)) else {
                continue;
            };
            if guarded || !declared.insert(name.clone()) {
                blocked.insert(name);
                continue;
            }
            if matches!(item.ty(), b"struct_item" | b"enum_item") && visible(item, src) {
                module.public_types.insert(name.clone());
            }
            if item.ty() == b"mod_item" && item.field(b"body").is_none() {
                module.children.insert(name);
            }
        }
        for &(index, method) in headers {
            if method.ty() != b"function_item"
                || !visible(method, src)
                || !method.parent().is_some_and(|n| n.ty() == b"source_file")
            {
                continue;
            }
            let symbol = &file.symbols[index];
            if let Some(params) = method.field(b"parameters") {
                module
                    .functions
                    .insert(symbol.name.clone(), (symbol, arity(params)));
            }
        }
        for name in blocked {
            module.children.remove(&name);
            module.public_types.remove(&name);
            module.functions.remove(&name);
            module.imports.remove(&name);
        }
        calls.retain(|name, arity| module.imports.contains_key(name) && arity.is_some());
        module.calls = calls;
        self.modules
            .entry(path.into())
            .and_modify(|m| *m = None)
            .or_insert(Some(module));
    }

    fn at(&self, path: &str) -> Option<&Module<'a>> {
        self.modules.get(path)?.as_ref()
    }

    fn target<'s>(
        &'s self,
        dir: &str,
        spec: &'s [String],
    ) -> Option<(&'s str, &'s Module<'a>, &'s str)> {
        let (name, parts) = spec.split_last()?;
        let mut path = dir.to_owned();
        let root = self.at(dir)?.root;
        let mut relative = true;
        for part in parts {
            match part.as_str() {
                "crate" if relative => {
                    while path != root {
                        let (parent, child) = path.rsplit_once('/')?;
                        if !self.at(parent)?.children.contains(child) {
                            return None;
                        }
                        path.truncate(parent.len());
                    }
                    relative = false;
                }
                "self" if relative => relative = false,
                "super" if relative && path != root => {
                    let (parent, child) = path.rsplit_once('/')?;
                    if !self.at(parent)?.children.contains(child) {
                        return None;
                    }
                    path.truncate(parent.len());
                }
                _ => {
                    relative = false;
                    if !self.at(&path)?.children.contains(part) {
                        return None;
                    }
                    path.push('/');
                    path.push_str(part);
                }
            }
        }
        let (dir, m) = self.modules.get_key_value(&path)?;
        Some((dir, m.as_ref()?, name))
    }

    // Primitive implementations are crate-wide, but the source directory
    // alone does not make an unregistered file part of this crate.
    pub(super) fn registered_root(&self, file: &str) -> Option<&'a str> {
        let (_, mut path) = location(file)?;
        let module = self.at(path)?;
        while path != module.root {
            let (parent, child) = path.rsplit_once('/')?;
            if !self.at(parent)?.children.contains(child) {
                return None;
            }
            path = parent;
        }
        Some(module.root)
    }

    // A crate-root import may cross several parent modules. Use the
    // registered tree, including alias and conditional declaration checks,
    // rather than translating its spelling to a guessed file path.
    pub(super) fn crate_type(&self, file: &str, alias: &str) -> Option<(&str, &str)> {
        let (_, path) = location(file)?;
        let spec = self.at(path)?.imports.get(alias)?.as_ref()?;
        if spec.first()?.as_str() != "crate" {
            return None;
        }
        let (_, dest, original) = self.target(path, spec)?;
        dest.public_types
            .contains(original)
            .then_some((stem(dest.file)?, original))
    }

    pub(super) fn resolve_prelude(&self, emit: &mut dyn FnMut(Relation)) {
        self.prelude.resolve(self, emit);
    }

    pub(super) fn finish(&mut self, candidates: &HashMap<String, Option<usize>>) -> Targets {
        let mut out = Targets::default();
        self.modules.retain(|_, m| {
            m.as_ref().and_then(|m| stem(m.file)).is_some_and(|p| {
                candidates
                    .get(&format!("{p}.rs"))
                    .is_some_and(Option::is_some)
            })
        });
        for (path, module) in &self.modules {
            let Some(module) = module else { continue };
            for (name, count) in &module.calls {
                let Some(Some(spec)) = module.imports.get(name) else {
                    continue;
                };
                if spec.last() != Some(name) {
                    continue;
                }
                let Some((dir, via, public)) = self.target(path, spec) else {
                    continue;
                };
                if !via.exports.contains(public) {
                    continue;
                }
                let Some(Some(reexport)) = via.imports.get(public) else {
                    continue;
                };
                let Some((_, dest, original)) = self.target(dir, reexport) else {
                    continue;
                };
                let Some(&(symbol, arity)) = dest.functions.get(original) else {
                    continue;
                };
                if *count != Some(arity) || module.file == dest.file {
                    continue;
                }
                let external = format!("external:symbol:{}.{name}", spec.join("::"));
                out.0
                    .entry(module.file.to_owned())
                    .or_default()
                    .insert(external, symbol.id.clone());
            }
        }
        out
    }
}

#[derive(Default)]
pub(super) struct Targets(HashMap<String, HashMap<String, String>>);

impl Targets {
    pub(super) fn frame<'a>(
        &'a self,
        mut frame: crate::edges::scip::Frame<'a>,
    ) -> crate::edges::scip::Frame<'a> {
        if frame.kind == "CALLS" {
            if let Some(target) = self.0.get(frame.file_path).and_then(|m| m.get(frame.to_id)) {
                frame.to_id = target;
            }
        }
        frame
    }

    pub(super) fn bind(&self, relation: &mut Relation) {
        if relation.kind != "CALLS" || relation.resolution != "import_external" {
            return;
        }
        let Some(evidence) = relation.evidence.first() else {
            return;
        };
        let Some(id) = self
            .0
            .get(evidence.file_path.as_str())
            .and_then(|m| m.get(&relation.to_id))
        else {
            return;
        };
        relation.to_id.clone_from(id);
        relation.target_kind = "symbol".into();
        relation.resolution = "import_resolved".into();
        relation.reason = "Rattle import resolved through an explicit module re-export".into();
        relation.relation_scope = "module".into();
        relation.confidence = 0.84;
    }
}
