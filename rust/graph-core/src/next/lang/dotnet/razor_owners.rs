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
            ("Courier.pickup", "Courier.East.choose"),
            ("Other.receive", "Other.East.choose"),
        ]
    );
}
