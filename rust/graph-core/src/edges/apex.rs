//! Apex uses a shared, case-insensitive namespace without import statements.
//! Resolve only explicit receivers and members of the current class. A unique
//! method name elsewhere in the project is not evidence of a call.
use super::*;
use crate::syntax::apex::{tokens, Token};

pub(super) struct Index<'a> {
    full: bool,
    names: HashMap<String, Option<&'a Symbol>>,
}

impl<'a> Index<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        let mut names = HashMap::new();
        for s in inv
            .files
            .iter()
            .filter(|f| f.language == "Apex")
            .flat_map(|f| &f.symbols)
        {
            names
                .entry(s.qualified_name.to_ascii_lowercase())
                .and_modify(|v| *v = None)
                .or_insert(Some(s));
        }
        Self {
            names,
            full: inv.full,
        }
    }

    fn lookup(&self, name: &str) -> Option<&'a Symbol> {
        self.names
            .get(&name.to_ascii_lowercase())
            .copied()
            .flatten()
    }

    pub fn resolve(&self, file: &File, emit: &mut dyn FnMut(Relation)) {
        let text = String::from_utf8_lossy(&file.content);
        let Ok(t) = tokens(&text) else { return };
        for from in &file.symbols {
            let start = t.partition_point(|v| v.start < from.source_start_byte);
            let end = t.partition_point(|v| v.start < from.source_end_byte);
            let Some(body) = (start..end).find(|&i| t[i].is("{")) else {
                continue;
            };
            let mut edges = Vec::<Relation>::new();
            let mut seen = HashMap::new();
            let mut add = |kind: &str, to: Option<&Symbol>, token: Token| {
                let mut r = match to {
                    Some(s) => resolved_call(
                        from,
                        s,
                        0.95,
                        "resolved Apex declaration",
                        if s.file_path == from.file_path {
                            "file"
                        } else {
                            "module"
                        },
                        if s.file_path == from.file_path {
                            "exact"
                        } else {
                            "package"
                        },
                    ),
                    None => Relation {
                        record_type: "relation",
                        from_id: from.id.clone(),
                        to_id: format!("external:type:{}", token.text),
                        confidence: 0.9,
                        reason: "Apex type reference".into(),
                        relation_scope: "external".into(),
                        resolution: "name_only".into(),
                        target_kind: "external".into(),
                        provenance: "EXTRACTED".into(),
                        ..Default::default()
                    },
                };
                r.kind = kind.into();
                let index = *seen
                    .entry((r.kind.clone(), r.to_id.clone()))
                    .or_insert_with(|| {
                        edges.push(r);
                        edges.len() - 1
                    });
                append_evidence(
                    &mut edges[index],
                    Evidence::new("identifier", &file.path, token.line, token.line, token.text),
                );
            };
            let header = &t[start..body];
            match from.kind.as_str() {
                "class" | "interface" if self.full => {
                    let mut relation = "";
                    let mut next = false;
                    for &v in header {
                        if v.is("extends") || v.is("implements") {
                            relation = if v.is("extends") {
                                "EXTENDS"
                            } else {
                                "IMPLEMENTS"
                            };
                            next = true;
                        } else if v.is(",") && !relation.is_empty() {
                            next = true;
                        } else if next && v.ident() {
                            let to = self.lookup(v.text).filter(|s| is_type(s));
                            add(relation, to, v);
                            if relation == "EXTENDS" {
                                add("INHERITS", to, v);
                            }
                            next = false;
                        }
                    }
                }
                "trigger" | "constructor" | "method" | "property" => {
                    if self.full && from.kind == "trigger" {
                        if let Some(pair) = header.windows(2).find(|w| w[0].is("on")) {
                            // Salesforce objects live outside the Apex class namespace.
                            add("USES_TYPE", None, pair[1]);
                        }
                    }
                    self.calls(from, &t, start, body, end, &mut add);
                }
                _ => {}
            }
            edges.into_iter().for_each(&mut *emit);
        }
    }

    fn calls<'src>(
        &self,
        from: &Symbol,
        t: &[Token<'src>],
        start: usize,
        body: usize,
        end: usize,
        mut add: impl FnMut(&str, Option<&'a Symbol>, Token<'src>),
    ) {
        let owner = from.qualified_name.rsplit_once('.').map_or("", |p| p.0);
        // Parameters and locals are scoped to their enclosing braces. Undo
        // bindings on exit instead of copying a scope per nested block.
        let mut bindings = HashMap::new();
        let mut changes = Vec::new();
        let mut scopes = Vec::new();
        let mut i = start;
        while i < end {
            let v = t[i];
            i += 1;
            if v.is("[") && t.get(i).is_some_and(|v| v.is("select") || v.is("find")) {
                i = v.pair + 1;
                continue;
            }
            if v.is("{") {
                scopes.push(changes.len());
            } else if v.is("}") {
                let base = scopes.pop().unwrap_or_default();
                for (name, prev) in changes.drain(base..).rev() {
                    if let Some(ty) = prev {
                        bindings.insert(name, ty);
                    } else {
                        bindings.remove(&name);
                    }
                }
            }
            if !v.ident() || i >= end {
                continue;
            }
            if t[i].ident() && self.lookup(v.text).is_some_and(is_type) {
                let name = t[i].text.to_ascii_lowercase();
                let prev = bindings.insert(name.clone(), v.text);
                changes.push((name, prev));
            }
            if i <= body || !t[i].is("(") {
                continue;
            }
            if t[i - 2].is("new") {
                if let Some(to) = self.lookup(v.text).filter(|s| is_type(s)) {
                    add("CONSTRUCTS", Some(to), v);
                }
                continue;
            }
            let mut receiver = owner;
            if t[i - 2].is(".") {
                let mut j = i - 3;
                if t[j].is("?") {
                    j -= 1;
                }
                let obj = t[j];
                if obj.is(")") && obj.pair >= 2 && t[obj.pair - 2].is("new") {
                    receiver = t[obj.pair - 1].text;
                } else if !obj.is("this") {
                    receiver = bindings
                        .get(&obj.text.to_ascii_lowercase())
                        .copied()
                        .or_else(|| self.member_type(owner, obj.text))
                        .unwrap_or(obj.text);
                }
            }
            if let Some(to) = self
                .lookup(&format!("{receiver}.{}", v.text))
                .filter(|s| s.kind == "method")
            {
                add("CALLS", Some(to), v);
            }
        }
    }

    fn member_type(&self, owner: &str, name: &str) -> Option<&'a str> {
        let s = self.lookup(&format!("{owner}.{name}"))?;
        if !matches!(s.kind.as_str(), "field" | "property") {
            return None;
        }
        let decl = tokens(&s.signature).ok()?;
        decl.windows(2)
            .find(|w| w[0].ident() && w[1].is(name))
            .map(|w| w[0].text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_receivers_scope_and_ambiguous_calls() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, source) in [
            (
                "A.cls",
                "class A { void run() {} void ignore() {} void ignore(Integer n) {} }",
            ),
            ("B.cls", "class B { void run() {} }"),
            (
                "C.cls",
                r#"class C {
    private A stored;
    void test(A arg) {
        arg?.RUN();
        { B arg = new B(); arg.run(); }
        stored.run(); this.done(); arg.run();
        String s = 'B.run()'; // B.run()
        List<Account> l = [SELECT Id FROM Account WHERE Name = :B.run()];
        arg.ignore(); unknown.run(); run();
    }
    void done() {}
}"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: source.as_bytes().to_owned(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut calls = Vec::new();
        Index::new(&inv).resolve(&inv.files[2], &mut |r| {
            if r.kind == "CALLS" {
                assert!(r.from_id.ends_with(":C.test"));
                calls.push((
                    r.to_id.rsplit(':').next().unwrap().to_owned(),
                    r.evidence.iter().map(|e| e.start_line).collect::<Vec<_>>(),
                ));
            }
        });
        assert_eq!(
            calls,
            [
                ("A.run".into(), vec![4, 6, 6]),
                ("B.run".into(), vec![5]),
                ("C.done".into(), vec![6])
            ]
        );
    }
}
