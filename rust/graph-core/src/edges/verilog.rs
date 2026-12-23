//! Resolve HDL references only against HDL definitions. Reuse the token view
//! on both fresh and cached symbols so an overlay sees the same call sites.
use super::*;
use crate::syntax::verilog::{identifier, tokens, Token};

fn unique<'a>(mut candidates: impl Iterator<Item = &'a Symbol>) -> Option<&'a Symbol> {
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

#[derive(Default)]
struct Scope<'a> {
    imports: HashSet<(&'a str, &'a str)>,
    includes: HashSet<&'a str>,
    instances: HashMap<&'a str, &'a str>,
}

impl<'a> Scope<'a> {
    // A parameter group may precede several instances, each with optional
    // array dimensions. Only a port list confirms an instantiation.
    fn bind_instances(&mut self, ts: &[Token<'a>], mut j: usize, target: &'a Symbol) -> bool {
        let word = |i: usize| ts.get(i).map_or("", |t| t.text);
        let after = |i: usize| ts[i].after;
        if word(j) == "#" && word(j + 1) == "(" {
            j = after(j + 1);
        }
        let mut bound = false;
        while identifier(word(j)) {
            let instance = word(j);
            j += 1;
            while word(j) == "[" {
                j = after(j);
            }
            if word(j) != "(" {
                break;
            }
            self.instances.insert(instance, &target.id);
            bound = true;
            j = after(j);
            if word(j) != "," {
                break;
            }
            j += 1;
        }
        bound
    }
}

// Prefer local declarations and explicit imports to wildcard imports. An
// ambiguous match in an inner scope still shadows names in outer scopes.
fn visible<'a>(
    candidates: impl Iterator<Item = &'a Symbol> + Clone,
    file: &File,
    scopes: &[Scope],
    owners: &[&Symbol],
    extends: bool,
) -> Option<&'a Symbol> {
    for (level, scope) in scopes.iter().enumerate().rev() {
        let container = level.checked_sub(1).map_or("", |n| owners[n].id.as_str());
        let mut local = candidates
            .clone()
            .filter(|s| s.container_id == container && (level > 0 || s.file_path == file.path))
            .peekable();
        if local.peek().is_some() {
            return unique(local);
        }
        for wildcard in [false, true] {
            let mut imported = candidates
                .clone()
                .filter(|s| {
                    if s.container_id.is_empty() {
                        return !wildcard && scope.includes.contains(s.file_path.as_str());
                    }
                    let item = if wildcard { "*" } else { s.name.as_str() };
                    scope.imports.contains(&(s.container_id.as_str(), item))
                })
                .peekable();
            if imported.peek().is_some() {
                return unique(imported);
            }
        }
    }
    if extends {
        unique(candidates.filter(|s| s.container_id.is_empty()))
    } else {
        None
    }
}

struct Index<'a> {
    files: HashMap<&'a str, &'a File>,
    names: ByName<'a>,
}

impl<'a> Index<'a> {
    fn top(&self, name: &str, kinds: &[&str]) -> Option<&'a Symbol> {
        unique(
            self.names
                .get(name)?
                .iter()
                .copied()
                .filter(|s| s.container_id.is_empty() && kinds.contains(&s.kind.as_str())),
        )
    }

    fn scan(&self, file: &'a File, emit: &mut dyn FnMut(Relation)) {
        let (ts, _) = tokens(&file.content);
        let word = |i: usize| ts.get(i).map_or("", |t| t.text);
        let mut scopes = vec![Scope::default()];
        let mut owners = Vec::<&Symbol>::new();
        let mut declarations = file.symbols.iter().peekable();
        let mut header = false;
        let mut i = 0;
        while i < ts.len() {
            let token = ts[i];
            let name = token.text;
            let prev = word(i.wrapping_sub(1));
            let next = word(i + 1);
            let before = word(i.wrapping_sub(2));
            while owners
                .last()
                .is_some_and(|s| s.source_end_byte <= token.start)
            {
                owners.pop();
                scopes.pop();
            }
            if declarations
                .peek()
                .is_some_and(|s| s.source_start_byte == token.start)
            {
                owners.push(declarations.next().unwrap());
                scopes.push(Scope::default());
                header = true;
            }
            let owner = owners.last().copied();
            let from = owner.map_or(&file.id, |s| &s.id);
            let mut edge = |kind: &str, to: &str, target: &str, reason: &str| {
                emit(Relation {
                    from_id: from.clone(),
                    to_id: to.into(),
                    kind: kind.into(),
                    confidence: 1.,
                    reason: reason.into(),
                    relation_scope: "module".into(),
                    resolution: if kind == "IMPORTS" {
                        "import_resolved"
                    } else {
                        "exact"
                    }
                    .into(),
                    target_kind: target.into(),
                    evidence: vec![Evidence::new(
                        "source", &file.path, token.line, token.line, name,
                    )],
                    ..Default::default()
                });
            };
            i += 1;
            if name == "`include" {
                if let Some(path) = next.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
                    let rel = modules::clean(directory(&file.path), path);
                    if let Some(f) = self
                        .files
                        .get(rel.as_str())
                        .or_else(|| self.files.get(path))
                    {
                        scopes.last_mut().unwrap().includes.insert(&f.path);
                        edge("IMPORTS", &f.id, "file", "Verilog include resolved by path");
                    }
                }
                continue;
            }
            if name == "import" {
                while identifier(word(i)) && word(i + 1) == "::" {
                    if let Some(pkg) = self.top(word(i), &["package"]) {
                        scopes
                            .last_mut()
                            .unwrap()
                            .imports
                            .insert((&pkg.id, word(i + 2)));
                        edge("IMPORTS", &pkg.id, "symbol", "SystemVerilog package import");
                    }
                    i += 3;
                    if word(i) != "," {
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            if name == ";" {
                header = false;
            }
            let Some(owner) = owner else { continue };
            let extends = prev == "extends" || prev == "::" && word(i.wrapping_sub(4)) == "extends";
            if !identifier(name) || next == "::" || header && !extends {
                continue;
            }
            if matches!(owner.kind.as_str(), "module" | "interface") && prev != "." {
                if let Some(target) = self.top(name, &["module", "interface", "primitive"]) {
                    if scopes.last_mut().unwrap().bind_instances(&ts, i, target) {
                        edge(
                            "CONSTRUCTS",
                            &target.id,
                            "symbol",
                            "HDL module or interface instantiation",
                        );
                    }
                }
            }
            let bare = next == ";"
                && matches!(prev, ";" | "begin" | "initial" | "else" | ")" | "::" | ".");
            if !extends && next != "(" && !bare {
                continue;
            }
            let Some(candidates) = self.names.get(name) else {
                continue;
            };
            let matches = || {
                candidates.iter().copied().filter(|s| {
                    if extends {
                        s.kind == "class"
                    } else {
                        s.kind == "task" || !bare && s.kind == "function"
                    }
                })
            };
            let target = if matches!(prev, "::" | ".") {
                let receiver = match (prev, before) {
                    ("::", _) => self
                        .top(before, &["package", "class"])
                        .map(|s| s.id.as_str()),
                    (".", "this") => owners
                        .iter()
                        .rev()
                        .find(|s| s.kind == "class")
                        .map(|s| s.id.as_str()),
                    _ => scopes
                        .iter()
                        .rev()
                        .find_map(|scope| scope.instances.get(before).copied()),
                };
                receiver.and_then(|id| unique(matches().filter(|s| s.container_id == id)))
            } else {
                visible(matches(), file, &scopes, &owners, extends)
            };
            if let Some(target) = target.filter(|s| s.id != owner.id) {
                if extends {
                    edge(
                        "EXTENDS",
                        &target.id,
                        "symbol",
                        "SystemVerilog class extends clause",
                    );
                } else {
                    edge(
                        "CALLS",
                        &target.id,
                        "symbol",
                        "HDL function or task invocation",
                    );
                }
            }
        }
    }
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let files = inv
        .files
        .iter()
        .filter(|f| !f.skip && matches!(f.language.as_str(), "Verilog" | "SystemVerilog"));
    let mut index = Index {
        files: HashMap::new(),
        names: HashMap::new(),
    };
    for f in files.clone() {
        index.files.insert(&f.path, f);
        for s in &f.symbols {
            index.names.entry(&s.name).or_default().push(s);
        }
    }
    for f in files {
        index.scan(f, emit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_visibility_and_shadowing() {
        let mut inv = Inventory {
            key: "fixture".into(),
            full: true,
            ..Default::default()
        };
        for (path, src) in [
            ("a.sv", "package a; task tick; endtask endpackage"),
            ("b.sv", "package b; task tick; endtask endpackage"),
            (
                "chip.sv",
                r#"
                module scoped; import a::tick; initial tick; endmodule
                module local_task; import a::*; task tick; endtask initial tick(); endmodule
                module neither; initial tick(); endmodule
                module both; import a::*, b::*; initial tick(); endmodule
                module preferred; import b::*, a::tick; initial tick(); endmodule
                module scoped_call; initial b::tick(); endmodule
                module masked; import a::*; initial $display("tick()"); /* tick(); */ endmodule
                "#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                id: path.into(),
                language: "SystemVerilog".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let names: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        let mut calls = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push((names[&r.from_id], names[&r.to_id]))
            }
        });
        assert_eq!(
            calls,
            [
                ("scoped", "a.tick"),
                ("local_task", "local_task.tick"),
                ("preferred", "a.tick"),
                ("scoped_call", "b.tick")
            ]
        );
    }
}
