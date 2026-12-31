use super::*;

fn records(files: &[(&str, &str)]) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|&(path, src)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Go".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    inv.manifests.insert(
        "go.mod".into(),
        b"module example.test/m\ngo 1.22\n".to_vec(),
    );
    crate::populate(&mut inv);
    let names: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.clone(), s.qualified_name.clone()))
        .collect();
    let mut rows = vec![];
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" || r.kind == "TESTS" {
                if let Some(from) = names.get(&r.from_id) {
                    let to = names
                        .get(&r.to_id)
                        .map(|v| v.as_str())
                        .unwrap_or_else(|| r.to_id.as_str().trim_start_matches("external:symbol:"));
                    let detail = r.evidence.last().map_or("", |e| e.detail.as_str());
                    rows.push(format!(
                        "{} {from} {to} {} {:.2} {detail}",
                        r.kind, r.resolution, r.confidence
                    ));
                }
            }
        },
        None,
    );
    rows.sort();
    rows
}

#[test]
fn range_element_shadows_package_after_multiple_results() {
    if !crate::next::selected("Go") {
        return;
    }
    let rows = records(&[(
        "pkg.go",
        r#"package demo
import "example.org/module"
type Item interface { Owner() }
type Group struct { All []Item }
func collect() (Group,error) {return Group{},nil}
func consume() {
 group,_ := collect()
 for _,module := range group.All {module.Owner()}
}
func real(){ module.Owner() }
"#,
    )]);
    let found: Vec<_> = rows
        .iter()
        .filter(|x| x.contains("module.Owner "))
        .collect();
    assert_eq!(
        found,
        ["CALLS real example.org/module.Owner import_external 0.78 module.Owner"],
        "{rows:?}"
    );
}

#[test]
fn range_index_and_interface_candidates() {
    if !crate::next::selected("Go") {
        return;
    }
    let rows = records(&[(
        "pkg.go",
        r#"package demo
type Item interface { Owner() }
type Book struct{}
func (*Book) Owner(){}
func indexed(items []*Book){ items[0].Owner() }
func each(items []*Book){for _,v:=range items{v.Owner()}}
func fan(items []Item){for _,v:=range items{v.Owner()}}
func built(){items:=make([]*Book,1);items[0].Owner()}
func alias(items []*Book){for _,v:=range items{x:=v;x.Owner()}}
func first(items []*Book){for _,v:=range items{v.Owner()};x:=&Book{};x.Owner()}
"#,
    )]);
    for expected in [
        "CALLS indexed Book.Owner type_inferred 0.77 items[].Owner",
        "CALLS each Book.Owner type_inferred 0.77 v.Owner",
        "CALLS fan Book.Owner type_inferred 0.70 v.Owner",
        "CALLS fan Item.Owner type_inferred 0.77 v.Owner",
        "CALLS built Book.Owner type_inferred 0.77 items[].Owner",
        "CALLS alias Book.Owner type_inferred 0.77 x.Owner",
        "CALLS first Book.Owner type_inferred 0.77 v.Owner",
    ] {
        assert!(
            rows.iter().any(|s| s == expected),
            "{expected} missing from {rows:?}"
        )
    }
}

#[test]
fn generic_instantiation_in_package_and_test() {
    if !crate::next::selected("Go") {
        return;
    }
    let rows = records(&[
        (
            "other/other.go",
            "package other\nfunc New[T any]() T {var z T;return z}\n",
        ),
        (
            "pkg.go",
            r#"package demo
import "example.test/m/other"
type Book struct{}
func New[T any]() T {var z T;return z}
func use(){_ = New[int](); _ = other.New[int]()}
func String() {}
func useString(){String()}
func Wrap(){}
func (Book) Wrap(){Wrap()}
"#,
        ),
        ("other.go", "package demo\nfunc peer(){_ = New[bool]()}\n"),
        (
            "pkg_test.go",
            r#"package demo
import "testing"
import "example.test/m/other"
func TestLocal(t *testing.T){_ = New[int]()}
func TestImported(t *testing.T){_ = other.New[int]()}
"#,
        ),
    ]);
    for expected in [
        "CALLS peer New package 0.80 New",
        "CALLS use New exact 0.92 New",
        "CALLS use New import_resolved 0.84 New",
        "CALLS useString String exact 0.92 String",
        "CALLS Book.Wrap Wrap exact 0.92 Wrap",
        "TESTS TestImported New import_resolved 0.80 New",
        "TESTS TestLocal New package 0.80 New",
    ] {
        assert!(
            rows.iter().any(|s| s == expected),
            "{expected} missing from {rows:?}"
        )
    }
}

#[test]
fn unrelated_multi_result_cannot_supply_range_element_type() {
    if !crate::next::selected("Go") {
        return;
    }
    let rows = records(&[
        (
            "pkg.go",
            r#"package demo
import "os"
func consume(path string) {
 fi,err:=os.Stat(path)
 if err!=nil || fi==nil {return}
 f,err:=os.Open(path)
 if err!=nil{return}
 fis,err:=f.Readdir(-1)
 for _,fi:=range fis {fi.Name()}
}
type Book struct{}
func (Book) Owner(){}
func List() ([]Book,error) {return nil,nil}
func use() (book *Book,err error) {
 books,err:=List()
 for _,book:=range books{book.Owner()}
 return nil,err
}
"#,
        ),
        (
            "decoy/mock.go",
            r#"package decoy
type FileInfo interface { Name() string }
func (Reader) Stat(string)(FileInfo,error){return nil,nil}
type Reader struct{}
type Metadata struct{}
func (Metadata) Name() string{return ""}
"#,
        ),
    ]);
    assert!(
        !rows
            .iter()
            .any(|x| x.starts_with("CALLS consume ") && x.contains(".Name ")),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|x| x == "CALLS use Book.Owner type_inferred 0.85 book.Owner"),
        "{rows:?}"
    );
}

#[test]
fn earliest_binding_and_generic_test_site_supply_evidence() {
    if !crate::next::selected("Go") {
        return;
    }
    let rows = records(&[
        (
            "other/other.go",
            "package other\nfunc Echo[T any](value T) T {return value}\n",
        ),
        (
            "pkg.go",
            r#"package demo
type Book struct{}
func (*Book) Owner(){}
type Library struct{books []Book}
func fetch() (Book,error) {return Book{},nil}
func (l Library) inspect(){
 for _,book:=range l.books {book.Owner()}
 book,err:=fetch()
 if err!=nil{return}
 book.Owner()
}
func List() ([]Book,error) {return nil,nil}
func returned() {
 book,err:=fetch()
 if err!=nil{return}
 _ = book
 books,err:=List()
 for _,book:=range books{book.Owner()}
}
func inferred() (book *Book,err error) {
 books,err:=List()
 for _,book:=range books{book.Owner()}
 return nil,err
}
"#,
        ),
        (
            "pkg_test.go",
            r#"package demo
import "testing"
import "example.test/m/other"
func TestBoth(t *testing.T){
 _ = other.Echo[int](1)
 _ = other.Echo(2)
}
"#,
        ),
    ]);
    for expected in [
        "CALLS Library.inspect Book.Owner type_inferred 0.77 book.Owner",
        "CALLS returned Book.Owner type_inferred 0.77 book.Owner",
        "CALLS inferred Book.Owner type_inferred 0.85 book.Owner",
        "CALLS TestBoth Echo import_resolved 0.84 Echo",
        "TESTS TestBoth Echo import_resolved 0.80 Echo",
    ] {
        assert!(
            rows.iter().any(|s| s == expected),
            "{expected} missing from {rows:?}"
        )
    }
}
