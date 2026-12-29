//! A nested class is visible through its declaring Razor page only.
//! Never register it as a project-wide C# short name.
use super::*;

#[derive(Default)]
pub(super) struct Nested<'a> {
    owners: HashMap<&'a str, &'a Symbol>,
    names: HashMap<(&'a str, &'a str), Option<&'a Symbol>>,
}

impl<'a> Nested<'a> {
    pub(super) fn new(file: &'a File) -> Self {
        let mut nested = Self::default();
        if file.language == "Razor" {
            for class in file.symbols.iter().filter(|s| s.kind == "class") {
                nested.owners.insert(&class.id, class);
                nested
                    .names
                    .entry((&class.container_id, &class.name))
                    .and_modify(|prior| *prior = None)
                    .or_insert(Some(class));
            }
        }
        if let Some(page) = file.symbols.first().filter(|_| !nested.owners.is_empty()) {
            nested.owners.insert(&page.id, page);
        }
        nested
    }

    pub(super) fn declaring(&self, page: &'a Symbol, from: &Symbol) -> &'a Symbol {
        self.owners
            .get(from.container_id.as_str())
            .copied()
            .unwrap_or(page)
    }

    // A freshly initialized local receiver wins over page-level members.
    // Require its immediately preceding statement to name one concrete
    // nested class. A cast, reassignment or subsequent block ends the proof.
    pub(super) fn fresh(&self, owner: &'a Symbol, before: &str, name: &str) -> Option<&'a Symbol> {
        if self.names.is_empty() {
            return None;
        }
        let (prior, tail) = before.rsplit_once(';')?;
        if !matches!(tail.trim(), "" | "return") {
            return None;
        }
        let stmt = prior.rsplit([';', '{', '}']).next()?;
        let decl = re!(r"^\s*(\w+)\s+@?(\w+)\s*=\s*new\s+(\w+)\s*\(\s*\)\s*$").captures(stmt)?;
        if &decl[2] != name || (&decl[1] != "var" && decl[1] != decl[3]) {
            return None;
        }
        self.lookup(owner, &decl[3])?
    }

    // A duplicate name shadows external types but cannot select a target.
    pub(super) fn lookup(&self, mut owner: &'a Symbol, name: &str) -> Option<Option<&'a Symbol>> {
        loop {
            if let Some(found) = self.names.get(&(owner.id.as_str(), name)) {
                return Some(*found);
            }
            let parent = *self.owners.get(owner.container_id.as_str())?;
            if parent.qualified_name.len() >= owner.qualified_name.len() {
                return None;
            }
            owner = parent;
        }
    }
}

#[test]
fn razor_nested_class_calls_are_local_to_the_declaring_page() {
    let page = |name: &str, code: &str| File {
        path: format!("{name}.razor"),
        id: format!("file:{name}.razor"),
        language: "Razor".into(),
        content: code.as_bytes().to_vec(),
        ..Default::default()
    };
    let mut inv = Inventory {
        full: true,
        files: vec![
            page(
                "Courier",
                r#"@code {
    class East { public static int choose() { return 1; } }
    class West { public static int choose() { return 2; } }
    int pickup() { return East.choose(); }
    int deliver() { return West.choose(); }
    class C { public int read() { return 3; } }
    int instance() { C temp = new C(); return temp.read(); }
    int inferred() { var temp = new C(); return temp.read(); }
    int changed(dynamic other) { var temp = new C(); temp = other; return temp.read(); }
    int shadow(dynamic East) { return East.choose(); }
}"#,
            ),
            page(
                "Other",
                r#"@code {
    class East { public static int choose() { return 3; } }
    int receive() { return East.choose(); }
}"#,
            ),
        ],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut pairs = vec![];
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS" {
                pairs.push((edge.from_id, edge.to_id));
            }
        },
        None,
    );
    let names: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (&s.id, s.qualified_name.as_str()))
        .collect();
    let mut calls = pairs
        .iter()
        .map(|(from, to)| (names[from], names[to]))
        .collect::<Vec<_>>();
    calls.sort_unstable();
    assert_eq!(
        calls,
        [
            ("Courier.deliver", "Courier.West.choose"),
            ("Courier.inferred", "Courier.C.read"),
            ("Courier.instance", "Courier.C.read"),
            ("Courier.pickup", "Courier.East.choose"),
            ("Other.receive", "Other.East.choose"),
        ]
    );
}
