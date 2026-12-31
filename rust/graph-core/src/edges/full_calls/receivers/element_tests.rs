//! Check the complete set of calls, including unexpected targets.
use super::*;

fn check(sources: &[(&str, &str)], expected: &[(&str, &str)]) {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: if path == "go.mod" { "Go Module" } else { "Go" }.into(),
            content: text.into(),
            ..Default::default()
        })
        .collect();
    let mut inv = Inventory {
        files,
        full: true,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let names = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s.qualified_name.as_str()))
        .collect::<HashMap<_, _>>();
    let mut found = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            let name = |id: &str| names.get(id).copied().unwrap_or("").to_owned();
            found.push((name(&r.from_id), name(&r.to_id)));
        }
    });
    let mut expected: Vec<_> = expected
        .iter()
        .map(|&(from, to)| (from.to_owned(), to.to_owned()))
        .collect();
    found.sort();
    found.dedup();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn go_range_variables_and_elements_have_the_element_type() {
    check(
        &[
            ("go.mod", "module example.com/a\n"),
            (
                "a.go",
                "package a\n\
                 type Order struct{}\nfunc (o *Order) Settle() {}\n\
                 type Shop struct{ byName map[string]*Order }\n\
                 func Slice(xs []*Order) { for _, x := range xs { x.Settle() } }\n\
                 func First(xs [2]Order) { xs[0].Settle() }\n\
                 func (s Shop) Field() { s.byName[\"a\"].Settle() }\n\
                 func Received(xs chan *Order) { for x := range xs { x.Settle() } }\n\
                 func Position(xs []*Order) { for x := range xs { x.Settle() } }\n\
                 func Hidden(xs []*Order, y any) { for _, x := range xs { x := y; x.Settle() } }\n\
                 func Generic[Order any](xs []Order) { for _, x := range xs { x.Settle() } }\n",
            ),
        ],
        &[
            ("Slice", "Order.Settle"),
            ("First", "Order.Settle"),
            ("Shop.Field", "Order.Settle"),
            ("Received", "Order.Settle"),
        ],
    );
}

#[test]
fn go_ranges_over_and_indexes_a_pointer_to_an_array() {
    check(
        &[(
            "a.go",
            "package a\n\
                 type Item struct{}\n\
                 func (Item) Ping() {}\n\
                 func Range(items *[2]Item) { for _, item := range items { item.Ping() } }\n\
                 func Index(items *[2]Item) { items[0].Ping() }\n",
        )],
        &[("Index", "Item.Ping"), ("Range", "Item.Ping")],
    );
}
