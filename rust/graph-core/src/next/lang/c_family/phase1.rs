//! Reduced differential witnesses checked against Clang.
use super::*;

fn edges(language: &str, sources: &[(&str, &str)]) -> Vec<(String, usize, usize)> {
    let mut inv = Inventory {
        full: true,
        files: sources
            .iter()
            .map(|&(path, source)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: language.into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut result = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if let Some(&from) = lines.get(&r.from_id) {
                result.push((
                    r.kind.to_string(),
                    from,
                    lines.get(&r.to_id).copied().unwrap_or(0),
                ));
            }
        },
        None,
    );
    result
}

#[test]
fn phase1_c_family_wrapped() {
    let rows = edges(
        "C++",
        &[
            (
                "client.cpp",
                r#"#include "lib.h"
struct Client : lib::Arg<int> {};"#,
            ),
            (
                "lib.h",
                r#"#define LIB_BEGIN_NAMESPACE namespace lib {
#define LIB_END_NAMESPACE }
LIB_BEGIN_NAMESPACE
template<class T> class Arg {};
LIB_END_NAMESPACE"#,
            ),
        ],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    assert!(has("EXTENDS", 2, 4), "{rows:?}");
    assert!(has("INHERITS", 2, 4));
}

#[test]
fn phase1_c_family_abi() {
    let rows = edges(
        "C++",
        &[
            (
                "client.cpp",
                r#"#include "lib/wire.h"
struct Client : lib::Target<int> {
    void read(int) override {}
};"#,
            ),
            (
                "lib/wire.h",
                r#"#define LIB_NAMESPACE_BEGIN namespace lib {
#define LIB_NAMESPACE_END }
LIB_NAMESPACE_BEGIN
template<class T> struct Target { virtual void read(T) = 0; };
LIB_NAMESPACE_END"#,
            ),
            (
                "old.h",
                r#"namespace lib {
template<class T> struct Target { virtual void read(T) = 0; };
}"#,
            ),
        ],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    // Do not choose the unrelated declaration in old.h while the
    // included namespace wrapper is ambiguous.
    assert!(!has("EXTENDS", 2, 2), "{rows:?}");
    assert!(!has("OVERRIDES", 3, 2));
}

#[test]
fn phase1_c_family_virtual() {
    let rows = edges(
        "C++",
        &[(
            "input.cpp",
            r#"namespace library {
template<class T> struct Box {
    template<class U> void append(U* a, U* b) {}
    virtual int size() { return 0; }
};
}
struct Buffer : library::Box<int> {
    template<class R> void append(R& value) {}
    int size() override { return 1; }
};"#,
        )],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    assert!(!has("OVERRIDES", 8, 3), "{rows:?}");
    assert!(has("OVERRIDES", 9, 4));
}

#[test]
fn phase1_c_family_invoke() {
    let rows = edges(
        "C++",
        &[(
            "input.cpp",
            r#"namespace lib {
    int read(int a) { return a; }
    int read(int a, int b) { return a+b; }
    int use() { return read(2); }
    template<int N> int count(int a) { return a+N; }
    int count(unsigned a) { return a; }
    int call() { return count<4>(5); }
}"#,
        )],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    assert!(has("CALLS", 4, 2));
    let legacy = !crate::next::selected("C++");
    assert_eq!(has("CALLS", 4, 3), legacy);
    assert!(has("CALLS", 7, 5));
    assert_eq!(has("CALLS", 7, 6), legacy);
}

#[test]
fn phase1_c_family_inherit() {
    let rows = edges(
        "C++",
        &[(
            "input.cpp",
            r#"namespace lib {
template<class T> struct Base {
    virtual int get() { return 0; }
    int read() { return 2; }
};
}
struct Item : lib::Base<int> {
    int get() override { return 1; }
    void call() { this->read(); }
};
int run(Item& item) { return item.read(); }"#,
        )],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    assert!(has("EXTENDS", 7, 2));
    assert!(has("OVERRIDES", 8, 3));
    assert!(has("CALLS", 9, 4));
    assert!(has("CALLS", 11, 4));
}

#[test]
fn phase1_c_family_std() {
    let rows = edges(
        "C++",
        &[(
            "input.cpp",
            r#"#include <string>
struct string {
    void replace(int n) {}
};
struct Value : std::string {
    void replace(int n) {}
};"#,
        )],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    assert_eq!(has("EXTENDS", 5, 2), !crate::next::use_family("C++"));
    assert_eq!(has("OVERRIDES", 6, 3), !crate::next::use_family("C++"));
}

#[test]
fn phase1_c_family_stdsame() {
    let rows = edges(
        "C++",
        &[(
            "input.cpp",
            r#"#include <string>
struct string : std::string {};"#,
        )],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    assert!(has("EXTENDS", 2, 0), "{rows:?}");
    assert!(has("INHERITS", 2, 0));
}

#[test]
fn phase1_c_family_macro() {
    let rows = edges(
        "C",
        &[
            (
                "helpers.h",
                r#"static int helper(int x) { return x; }
#define API(X) helper(X)
#define DISPATCH(X) API(X)
#define ALIAS helper
#define CALL(X) do { helper(X); } while (0)"#,
            ),
            (
                "input.c",
                r#"#include "helpers.h"
int use(int x);
int other(int x);
void emit(int x);

int use(int x) {return DISPATCH(x);}
int other(int x) {int y = ALIAS(x); return y;}
void emit(int x) {CALL(x);}"#,
            ),
        ],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    let expands = crate::next::selected("C");
    assert_eq!(has("CALLS", 6, 1), expands);
    assert_eq!(has("CALLS", 7, 1), expands);
    assert_eq!(has("CALLS", 8, 1), expands);
}

#[test]
fn phase1_c_family_objc() {
    let rows = edges(
        "Objective-C",
        &[(
            "input.m",
            r#"@interface Store
+ (instancetype)open;
+ (instancetype)alloc;
- (instancetype)initWithValue:(int)value;
- (void)reload;
@end
@implementation Store
+ (instancetype)open {return 0;}
+ (instancetype)alloc {return 0;}
- (instancetype)initWithValue:(int)value {return self;}
- (void)reload {}
@end
@interface Cache
- (void)refresh;
@end
@implementation Cache
- (void)refresh {
    [[Store open] reload];
    [[Store alloc] initWithValue:2];
}
@end"#,
        )],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    let messages = crate::next::selected("Objective-C");
    assert_eq!(has("CALLS", 17, 10), messages);
    assert_eq!(has("CALLS", 17, 11), messages);
}

#[test]
fn phase1_c_family_warning() {
    let rows = edges(
        "C++",
        &[(
            "input.cpp",
            r#"#define FMT_MSC_WARNING(...)
struct Packet {
    using Handler = void (*)();
    FMT_MSC_WARNING(suppress : 4)
    Packet(Handler fn, int n) : n_(n), fn_(fn) {}
    int n_;
    Handler fn_;
    FMT_MSC_WARNING(suppress : 5)
    int flag;
};"#,
        )],
    );
    let has = |kind: &str, from, to| rows.contains(&(kind.to_owned(), from, to));
    if crate::next::selected("C++") {
        assert!(has("PARAM_TYPE", 5, 3), "{rows:?}");
        assert!(!has("CONSTRUCTS", 4, 2));
    }
}

#[test]
fn phase1_c_family_warning_field() {
    let rows = edges(
        "C++",
        &[(
            "input.cpp",
            r#"#define FMT_MSC_WARNING(...)
struct Device {
    int read() { return 1; }
};
class Host {
    FMT_MSC_WARNING(suppress : 4)
    Device device;
public:
    int use() { return device.read(); }
};"#,
        )],
    );
    // This test calls the new linker directly, bypassing CLI dispatch.
    assert!(rows.contains(&("CALLS".into(), 9, 3)), "{rows:?}");
}

#[test]
fn phase1_c_family_local_wrapped() {
    let rows = edges(
        "C++",
        &[
            (
                "use.cpp",
                r#"#include "api.h"
void use() {
    struct Local final : api::inner::Entry<int> {} local;
}"#,
            ),
            (
                "api.h",
                r#"#define API_BEGIN_NAMESPACE namespace api {
#define API_END_NAMESPACE }
API_BEGIN_NAMESPACE
namespace inner {
template<class T> struct Entry {};
}
API_END_NAMESPACE"#,
            ),
        ],
    );
    for kind in ["EXTENDS", "INHERITS"] {
        assert!(rows.contains(&(kind.to_owned(), 3, 5)), "{rows:?}");
    }
}

#[test]
fn phase1_c_family_homonym_wrapped() {
    let rows = edges(
        "C++",
        &[
            (
                "use.cpp",
                r#"#include "api.h"
struct Handler : api::Handler<int> {
    void process(int) override {}
};"#,
            ),
            (
                "api.h",
                r#"#define API_BEGIN_NAMESPACE namespace api {
#define API_END_NAMESPACE }
API_BEGIN_NAMESPACE
template<class T> struct Handler {
    virtual void process(T) {}
};
API_END_NAMESPACE"#,
            ),
        ],
    );
    for kind in ["EXTENDS", "INHERITS"] {
        assert!(rows.contains(&(kind.to_owned(), 2, 4)), "{rows:?}");
    }
    assert!(rows.contains(&("OVERRIDES".to_owned(), 3, 5)), "{rows:?}");
}

#[test]
fn phase1_c_family_warning_diagnostics() {
    if !crate::next::selected("C++") {
        return;
    }
    let prefix = r#"#define FMT_MSC_WARNING(...)
#define FMT_GCC_PRAGMA(...)
FMT_GCC_PRAGMA("GCC push_options")
FMT_MSC_WARNING(suppress : 100)
FMT_MSC_WARNING(suppress : 101)
int number;
"#;
    let more = r#"#define OTHER_ANNOTATION(...)
OTHER_ANNOTATION(ignore : 4711)
int answer;"#;
    for suffix in ["", more] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "file:use.cpp".into(),
                path: "use.cpp".into(),
                language: "C++".into(),
                content: format!("{prefix}{suffix}").into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        if suffix.is_empty() {
            assert!(inv.failures.is_empty());
        } else {
            assert_eq!(inv.failures.len(), 1);
            let diagnostic = &inv.failures[0];
            assert_eq!(diagnostic.code, "E_PARSE_ERROR");
            assert!(diagnostic.detail.contains("line 8"));
            assert!(!diagnostic.detail.contains("FMT_"));
        }
    }
}
