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

#[test]
fn go_collection_results_substitute_receiver_parameters_only_when_known() {
    check(
        &[(
            "generic.go",
            r#"package a
type T struct{}
func (T) Run() {}
type Other struct{}
func (Other) Run() {}
type Box[T any] struct{ Items []T }
func (b Box[T]) All() []T { return b.Items }
func (b *Box[U]) Fixed() []T { return nil }
func Concrete(b Box[Other]) { b.All()[0].Run() }
func Shadow[T interface{ Run() }](b Box[T]) { b.All()[0].Run() }
func Independent(b Box[Other]) { b.Fixed()[0].Run() }
"#,
        )],
        &[
            ("Concrete", "Box.All"),
            ("Concrete", "Other.Run"),
            ("Shadow", "Box.All"),
            ("Independent", "Box.Fixed"),
            ("Independent", "T.Run"),
        ],
    );
}

#[test]
fn go_pointer_methods_require_addressable_elements_or_pointers() {
    check(
        &[(
            "elements.go",
            r#"package a
type Item struct{}
func (*Item) Edit() {}
func (Item) Read() {}
type Table map[int]Item
type Stream <-chan Item
func MapValue(m map[int]Item) { m[0].Read() }
func ChannelValue(c chan Item) { (<-c).Read() }
func MapPointer(m map[int]*Item) { m[0].Edit() }
func ChannelPointer(c chan *Item) { (<-c).Edit() }
func MapLocal(m Table) { v := m[0]; v.Edit() }
func ChannelLocal(c Stream) { v := <-c; v.Edit() }
func MapRange(m Table) { for _, v := range m { v.Edit() } }
func ChannelRange(c Stream) { for v := range c { v.Edit() } }
func Slice(m map[int][]Item) { m[0][0].Edit() }
func Array(a *[1]Item) { a[0].Edit() }
func BadMap(m map[int]Item) { m[0].Edit() }
func BadChannel(c chan Item) { (<-c).Edit() }
func BadTable(m Table) { m[0].Edit() }
func BadStream(c Stream) { (<-c).Edit() }
func BadArray(m map[int][1]Item) { m[0][0].Edit() }
"#,
        )],
        &[
            ("MapValue", "Item.Read"),
            ("ChannelValue", "Item.Read"),
            ("MapPointer", "Item.Edit"),
            ("ChannelPointer", "Item.Edit"),
            ("MapLocal", "Item.Edit"),
            ("ChannelLocal", "Item.Edit"),
            ("MapRange", "Item.Edit"),
            ("ChannelRange", "Item.Edit"),
            ("Slice", "Item.Edit"),
            ("Array", "Item.Edit"),
        ],
    );
}
