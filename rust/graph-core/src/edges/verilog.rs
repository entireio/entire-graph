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
    constructs: HashMap<usize, &'a Symbol>,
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
        // An out-of-class definition has a semantic parent that is
        // absent from the lexical stack. Consult it before file scope.
        if let Some(owner) = level.checked_sub(1).map(|n| owners[n]) {
            let parent = owner.container_id.as_str();
            if !parent.is_empty() && (level == 1 || owners[level - 2].id != parent) {
                let mut members = candidates
                    .clone()
                    .filter(|s| s.container_id == parent)
                    .peekable();
                if members.peek().is_some() {
                    return unique(members);
                }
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

    // Instances are visible throughout their declaring scope. Collect them
    // before looking up hierarchical calls, excluding nested declarations.
    fn instances(&self, file: &'a File, ts: &[Token<'a>]) -> HashMap<usize, Scope<'a>> {
        let mut scopes = HashMap::<usize, Scope>::new();
        let mut owners = Vec::<&Symbol>::new();
        let mut declarations = file.symbols.iter().peekable();
        let mut header = true;
        for (i, t) in ts.iter().enumerate() {
            while owners.last().is_some_and(|s| s.source_end_byte <= t.start) {
                owners.pop();
            }
            if declarations
                .peek()
                .is_some_and(|s| s.source_start_byte == t.start)
            {
                owners.push(declarations.next().unwrap());
                header = true;
            }
            if t.text == ";" {
                header = false;
            }
            let Some(owner) = owners.last() else { continue };
            if header
                || !matches!(owner.kind.as_str(), "module" | "interface")
                || (i > 0 && ts[i - 1].text == ".")
            {
                continue;
            }
            if let Some(target) = self.top(t.text, &["module", "interface", "primitive"]) {
                let scope = scopes.entry(owner.source_start_byte).or_default();
                if scope.bind_instances(ts, i + 1, target) {
                    scope.constructs.insert(t.start, target);
                }
            }
        }
        scopes
    }

    fn scan(&self, file: &'a File, emit: &mut dyn FnMut(Relation)) {
        let (ts, _) = tokens(&file.content);
        let word = |i: usize| ts.get(i).map_or("", |t| t.text);
        let mut bindings = self.instances(file, &ts);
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
                scopes.push(bindings.remove(&token.start).unwrap_or_default());
                header = true;
            }
            // Prototypes have no body symbol to enter. Their argument
            // lists are declaration syntax, never calls from the class.
            if matches!(name, "function" | "task") {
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
            if let Some(target) = scopes.last().unwrap().constructs.get(&token.start) {
                edge(
                    "CONSTRUCTS",
                    &target.id,
                    "symbol",
                    "HDL module or interface instantiation",
                );
            }
            // Parenthesized controls end at ')'. Simple delay and event
            // controls put one value token between the marker and task.
            let timed = matches!(before, "#" | "@")
                && (identifier(prev)
                    || prev.starts_with(|c: char| c.is_ascii_digit())
                    || prev == "*");
            let bare = next == ";"
                && (timed || matches!(prev, ";" | "begin" | "initial" | "else" | ")" | "::" | "."));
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
                        .map(|s| s.id.as_str())
                        .or_else(|| {
                            (!owner.container_id.is_empty()).then_some(owner.container_id.as_str())
                        }),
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
    fn bare_task_after_timing_control() {
        for control in ["#5", "#(5)", "#DELAY", "@changed", "@(posedge clock)", "@*"] {
            let src = format!("module board; task tick; endtask initial {control} tick; endmodule");
            let mut inv = Inventory {
                key: "fixture".into(),
                full: true,
                files: vec![File {
                    id: "board.sv".into(),
                    path: "board.sv".into(),
                    language: "SystemVerilog".into(),
                    content: src.into_bytes(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let symbols = &inv.files[0].symbols;
            let mut calls = Vec::new();
            resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push((r.from_id, r.to_id))
                }
            });
            assert_eq!(
                calls,
                [(symbols[0].id.clone(), symbols[1].id.clone())],
                "{control}"
            );
        }
    }

    #[test]
    fn escaped_names_and_forward_instance_calls() {
        for body in [
            r"initial u.\tick.now (); \foo.bar u();",
            r"\foo.bar u(); initial u.\tick.now ();",
        ] {
            let src = format!(
                r"module \foo.bar ; task \tick.now (); endtask endmodule
module board; {body} endmodule
interface bus; initial u.\tick.now (); \foo.bar u(); endinterface
module unrelated; initial u.\tick.now (); endmodule"
            );
            let mut inv = Inventory {
                key: "fixture".into(),
                full: true,
                files: vec![File {
                    id: "chip.sv".into(),
                    path: "chip.sv".into(),
                    language: "SystemVerilog".into(),
                    content: src.into_bytes(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let symbols = &inv.files[0].symbols;
            assert_eq!(symbols[0].name, r"\foo.bar");
            assert_eq!(symbols[1].name, r"\tick.now");
            assert_eq!(symbols[1].container_id, symbols[0].id);
            let mut edges = Vec::new();
            resolve(&inv, &mut |r| edges.push((r.from_id, r.kind, r.to_id)));
            assert_eq!(edges.len(), 4, "{edges:?}");
            for owner in &symbols[2..=3] {
                for (kind, index) in [("CONSTRUCTS", 0), ("CALLS", 1)] {
                    assert!(
                        edges.contains(&(owner.id.clone(), kind.into(), symbols[index].id.clone())),
                        "{edges:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn out_of_class_definitions_have_a_class_owner() {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                path: "defs.sv".into(),
                id: "defs.sv".into(),
                language: "SystemVerilog".into(),
                content: br#"class C;
  extern static function int f();
  extern static task g();
endclass
task g(); endtask
function int C::f(); g(); return 1; endfunction
task C::g(); endtask
module top; initial begin C::f(); C::g(); end endmodule"#
                    .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty());
        let symbols = &inv.files[0].symbols;
        let mut calls = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push(r.to_id)
            }
        });
        assert_eq!(calls.len(), 3, "prototype calls: {calls:?}");
        let method = symbols.iter().find(|s| s.qualified_name == "C.g").unwrap();
        assert_eq!(
            calls.iter().filter(|id| **id == method.id).count(),
            2,
            "{calls:?}"
        );
        for method in ["C.f", "C.g"] {
            let s = symbols.iter().find(|s| s.qualified_name == method).unwrap();
            assert_eq!(s.container_id, symbols[0].id);
            assert!(calls.contains(&s.id), "{calls:?}");
        }
    }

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
