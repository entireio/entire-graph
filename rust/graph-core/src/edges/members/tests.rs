//! Each case pairs the edges the pass adds with a control and with negative
//! cases that must stay without an edge.
use crate::model::*;

const REASONS: &[&str] = &[
    "field type of the holding type",
    "type argument in the declaration header",
    "annotation or attribute applied to the declaration",
    "decorator applied to the declaration",
    "class literal",
    "class name literal",
    "instanceof operand",
    "caught exception type",
    "static member access",
    "typeof operand",
    "type argument",
    "read of a constant",
];

// `from KIND to` for every relation this pass adds, by qualified name.
fn edges(language: &str, files: &[(&str, &str)]) -> Vec<String> {
    edges_shown(language, files, false)
}

// As `edges`, with the target's file when `show_file` is set.
fn edges_shown(language: &str, files: &[(&str, &str)], show_file: bool) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        ..Default::default()
    };
    for (path, text) in files {
        if path.ends_with("go.mod") {
            inv.manifests
                .insert((*path).into(), text.as_bytes().to_vec());
            continue;
        }
        inv.files.push(File {
            id: format!("file:{path}"),
            path: (*path).into(),
            language: language.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        });
    }
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = || inv.files.iter().flat_map(|f| &f.symbols);
    let mut out = Vec::new();
    crate::edges::signature::resolve(&inv, &mut |r| {
        if !REASONS.contains(&r.reason.as_str()) {
            return;
        }
        // A read in module code belongs to the file.
        let from = symbols()
            .find(|s| s.id == r.from_id)
            .map_or_else(|| r.from_id.clone(), |s| s.qualified_name.clone());
        let to = symbols().find(|s| s.id == r.to_id).unwrap();
        let target = if show_file {
            format!("{}:{}", to.file_path, to.qualified_name)
        } else {
            to.qualified_name.clone()
        };
        out.push(format!("{from} {} {target}", r.kind));
    });
    out.sort();
    out.dedup();
    out
}

fn want(rows: &[&str]) -> Vec<String> {
    let mut rows: Vec<_> = rows.iter().map(|r| r.to_string()).collect();
    rows.sort();
    rows
}

#[test]
fn field_types_relate_the_holding_type() {
    let cases: &[(&str, &[(&str, &str)], &[&str])] = &[
        (
            "Go",
            &[(
                "m/model.go",
                "package m\ntype Customer struct{ Name string }\ntype Order struct {\n\tBuyer *Customer `json:\"buyer\"`\n\tItems []Customer\n\tNote string\n}\n",
            )],
            &["Order USES_TYPE Customer"],
        ),
        (
            "Java",
            &[
                ("p/Customer.java", "package p;\npublic class Customer {}\n"),
                (
                    "p/Order.java",
                    "package p;\nimport java.util.List;\npublic class Order {\n  private Customer buyer;\n  private List<Customer> others;\n  private int count;\n}\n",
                ),
            ],
            &["Order USES_TYPE Customer"],
        ),
        (
            "Kotlin",
            &[(
                "Model.kt",
                "package shop\nclass Customer\nclass Order(val owner: Customer) {\n    val buyer: Customer? = null\n}\n",
            )],
            &["Order USES_TYPE Customer"],
        ),
        (
            "C#",
            &[(
                "Model.cs",
                "namespace S {\n  public class Widget {}\n  public class Box<T> {}\n  public class Owner {\n    private Box<Widget> _w;\n    public Widget Main { get; set; }\n  }\n}\n",
            )],
            &["Owner USES_TYPE Box", "Owner USES_TYPE Widget"],
        ),
        (
            "C++",
            &[(
                "model.h",
                "struct Customer { int id; };\nclass Order {\npublic:\n    Customer buyer;\n    int count;\n};\n",
            )],
            &["Order USES_TYPE Customer"],
        ),
        (
            "Rust",
            &[(
                "src/lib.rs",
                "pub struct Logger;\npub struct Dim;\npub struct Config;\npub struct Range;\npub struct Named { lg: Logger, span: std::ops::Range<usize> }\npub struct Wrap(Logger, Config);\npub enum Event {\n    #[allow(dead_code)]\n    Click(Logger),\n    Resize { size: Dim },\n    Quit = 3,\n}\n",
            )],
            &[
                "Event USES_TYPE Dim",
                "Event USES_TYPE Logger",
                "Named USES_TYPE Logger",
                "Wrap USES_TYPE Config",
                "Wrap USES_TYPE Logger",
            ],
        ),
        (
            "Swift",
            &[(
                "Model.swift",
                "struct Session {}\nstruct Holder {\n    var s: Session\n}\nenum Event {\n    case started(Session)\n    case stopped(reason: Session)\n    func describe() -> String { return \"\" }\n}\n",
            )],
            &["Event USES_TYPE Session", "Holder USES_TYPE Session"],
        ),
        (
            "TypeScript",
            &[(
                "src/order.ts",
                "export class Customer {}\nexport class Order {\n  buyer: Customer;\n  others: Customer[] = [];\n  untyped = 1;\n}\n",
            )],
            &["Order USES_TYPE Customer"],
        ),
        (
            "PHP",
            &[(
                "src/Order.php",
                "<?php\nnamespace Shop;\nclass Customer {}\nclass Repo {}\nclass Order {\n    private Customer $buyer;\n    public function __construct(private Repo $repo) {}\n    public function m(Customer $c) { $x = 1; }\n}\n",
            )],
            &["Shop.Order USES_TYPE Shop.Customer", "Shop.Order USES_TYPE Shop.Repo"],
        ),
        (
            "Python",
            &[(
                "shop/order.py",
                "class Customer:\n    pass\n\n\nclass Repo:\n    pass\n\n\nclass Order:\n    buyer: Customer\n    repo: \"Repo\" = None\n    count: int = 0\n\n    def m(self):\n        local: Customer = None\n        return local\n",
            )],
            &["Order USES_TYPE Customer", "Order USES_TYPE Repo"],
        ),
        (
            "Dart",
            &[(
                "lib/a.dart",
                "class Customer {}\nclass Order {\n  Customer buyer;\n  final List<Customer> others = [];\n  var count = 0;\n  Order(this.buyer);\n}\n",
            )],
            &["Order USES_TYPE Customer"],
        ),
        (
            "Scala",
            &[(
                "a.scala",
                "class Customer\nclass Repo\nclass Order(val repo: Repo, plain: Customer) {\n  var buyer: Customer = null\n}\ncase class Line(item: Customer, qty: Int)\n",
            )],
            &[
                "Line USES_TYPE Customer",
                "Order USES_TYPE Customer",
                "Order USES_TYPE Repo",
            ],
        ),
    ];
    for (language, files, rows) in cases {
        assert_eq!(edges(language, files), want(rows), "{language}");
    }
}

#[test]
fn a_type_parameter_field_names_no_repository_type() {
    let rows = edges(
        "Java",
        &[
            ("p/T.java", "package p;\npublic class T {}\n"),
            (
                "p/Box.java",
                "package p;\npublic class Box<T> {\n  T value;\n}\n",
            ),
            (
                "p/Real.java",
                "package p;\npublic class Real {\n  T value;\n}\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["Real USES_TYPE T"]));
}

#[test]
fn annotations_attributes_and_decorators_relate_what_they_mark() {
    let cases: &[(&str, &[(&str, &str)], &[&str])] = &[
        (
            "Java",
            &[
                ("p/Audited.java", "package p;\npublic @interface Audited {}\n"),
                ("p/Money.java", "package p;\npublic class Money {}\n"),
                ("p/Marker.java", "package p;\npublic class Marker {}\n"),
                (
                    "p/Svc.java",
                    "package p;\n@Audited(Money.class)\npublic class Svc {\n  @Marker\n  public void run() {}\n  @Override\n  public String toString() { return \"\"; }\n  @javax.annotation.Audited\n  public void other() {}\n}\n",
                ),
            ],
            &[
                "Svc USES_TYPE Audited",
                "Svc USES_TYPE Money",
                "Svc.run USES_TYPE Marker",
            ],
        ),
        (
            "C#",
            &[(
                "A.cs",
                "namespace S {\n  public class AuditedAttribute : System.Attribute {}\n  [Audited, System.Obsolete]\n  public class Svc {\n    [Audited(\"x\")]\n    public void Run() {}\n  }\n}\n",
            )],
            &[
                "Svc USES_TYPE AuditedAttribute",
                "Svc.Run USES_TYPE AuditedAttribute",
            ],
        ),
        (
            "PHP",
            &[(
                "src/A.php",
                "<?php\nnamespace Shop;\n#[\\Attribute]\nclass Marker {}\n#[Marker, Deprecated('x')]\nclass Home {\n    #[Marker]\n    public function run() {}\n}\n",
            )],
            &["Shop.Home USES_TYPE Shop.Marker", "Shop.Home.run USES_TYPE Shop.Marker"],
        ),
        (
            "Kotlin",
            &[(
                "A.kt",
                "package p\nannotation class Entity(val name: String)\n@Entity(\"u\")\nclass User\n",
            )],
            &["User USES_TYPE Entity"],
        ),
        (
            "Python",
            &[(
                "svc.py",
                "def log_call(fn):\n    return fn\n\n\nclass Marker:\n    pass\n\n\n@Marker\nclass Svc:\n    @log_call\n    def plain(self):\n        pass\n\n    @staticmethod\n    def other():\n        pass\n\n\n@log_call\ndef top():\n    pass\n\n\n@log_call(1)\ndef factory():\n    pass\n",
            )],
            &[
                "Svc USES_TYPE Marker",
                "Svc.plain CALLS log_call",
                "top CALLS log_call",
            ],
        ),
        (
            "TypeScript",
            &[
                (
                    "src/deco.ts",
                    "export function Log(target: any): any { return target; }\nexport function Auth(role: string): any { return (t: any) => t; }\n",
                ),
                (
                    "src/svc.ts",
                    "import { Log, Auth } from \"./deco\";\n@Log\nexport class TSvc {\n  @Auth(\"admin\")\n  run() {}\n}\n",
                ),
            ],
            &["TSvc CALLS Log", "TSvc.run CALLS Auth"],
        ),
    ];
    for (language, files, rows) in cases {
        assert_eq!(edges(language, files), want(rows), "{language}");
    }
}

#[test]
fn php_type_operators_relate_the_code_that_names_them() {
    let rows = edges(
        "PHP",
        &[(
            "src/A.php",
            "<?php\nnamespace App;\nclass InstT {}\nclass CatchT extends \\Exception {}\nclass OtherT extends \\Exception {}\nclass ConstT { const LIMIT = 3; public static $count = 0; }\nclass RefT {}\nclass Svc {\n    const OWN = 1;\n    public function run($x, $o) {\n        if ($x instanceof InstT) { return ConstT::LIMIT + ConstT::$count; }\n        try { $n = RefT::class; } catch (CatchT | OtherT $e) { return 0; }\n        return self::OWN + static::OWN + $o::OWN;\n    }\n}\n",
        )],
    );
    assert_eq!(
        rows,
        want(&[
            "App.Svc.run READS_FIELD App.ConstT.LIMIT",
            "App.Svc.run READS_FIELD App.Svc.OWN",
            "App.Svc.run USES_TYPE App.CatchT",
            "App.Svc.run USES_TYPE App.ConstT",
            "App.Svc.run USES_TYPE App.InstT",
            "App.Svc.run USES_TYPE App.OtherT",
            "App.Svc.run USES_TYPE App.RefT",
        ])
    );
}

#[test]
fn php_enum_reads_keep_unicode_identifier_boundaries() {
    let rows = edges(
        "PHP",
        &[(
            "Role.php",
            r#"<?php
enum Role { case Viewer; case Unused; }
enum ÉRole { case Viewer; case Éditeur; }
function plain() { return Role::Viewer; }
function accented() { return ÉRole::Viewer; }
function member() { return ÉRole::Éditeur; }
function dynamic($ÉRole) { return $ÉRole::Viewer; }
function dynamicAscii($Role) { return $Role::Viewer; }
function missing() { return MissingÉRole::Viewer; }
"#,
        )],
    );
    assert_eq!(
        rows,
        want(&[
            "plain USES_TYPE Role",
            "plain READS_FIELD Role.Viewer",
            "accented USES_TYPE ÉRole",
            "accented READS_FIELD ÉRole.Viewer",
            "member USES_TYPE ÉRole",
            "member READS_FIELD ÉRole.Éditeur",
        ])
    );
}

#[test]
fn php_enum_cases_use_the_declaring_enum() {
    let rows = edges(
        "PHP",
        &[
            (
                "Role.php",
                r#"<?php
namespace App;
enum Role: string {
    #[Deprecated]
    case Viewer = 'viewer';
    case Admin = 'admin';
    public function active() { return $this === self::Viewer; }
    public static function first() { return static::Viewer; }
}
enum Other { case Viewer; }
function otherRole() { return Other::Viewer; }
function choose() { return Role /* owner */ :: Viewer->value; }
function dynamic($Role, $obj) { return [$Role::Viewer, $obj->Role::Viewer]; }
function ignored() { return [Role::Viewer(), 'Role::Admin', Missing::Viewer]; }
"#,
            ),
            (
                "Reader.php",
                r#"<?php
namespace Client;
use App\Role as Permission;
function imported() { return Permission::Viewer; }
function qualified() { return \App\Role::Viewer; }
"#,
            ),
        ],
    );
    let reads: Vec<_> = rows
        .iter()
        .filter(|r| r.contains(" READS_FIELD "))
        .cloned()
        .collect();
    assert_eq!(
        reads,
        want(&[
            "App.Role.active READS_FIELD App.Role.Viewer",
            "App.Role.first READS_FIELD App.Role.Viewer",
            "App.choose READS_FIELD App.Role.Viewer",
            "App.otherRole READS_FIELD App.Other.Viewer",
            "Client.imported READS_FIELD App.Role.Viewer",
            "Client.qualified READS_FIELD App.Role.Viewer",
        ])
    );
    assert!(rows.iter().any(|r| r == "App.choose USES_TYPE App.Role"));
}

#[test]
fn csharp_type_arguments_relate_their_user() {
    let rows = edges(
        "C#",
        &[(
            "A.cs",
            "namespace App {\n  public class Widget {}\n  public class IEpsilon {}\n  public class Count {}\n  public interface IFixture<T> {}\n  public class Reg { public T Do<T>() { return default(T); } }\n  public class Tests : IFixture<Widget> {\n    public void Run(Reg r, int a, int b) {\n      r.Do<IEpsilon>();\n      var t = typeof(Count);\n      for (int i = 0; i<a; i++) {}\n      if (a < b && b > (a)) {}\n    }\n  }\n  public class Generic<T> { public void M() { var x = typeof(T); } }\n}\n",
        )],
    );
    assert_eq!(
        rows,
        want(&[
            "Tests USES_TYPE Widget",
            "Tests.Run USES_TYPE Count",
            "Tests.Run USES_TYPE IEpsilon",
        ])
    );
}

#[test]
fn class_literals_relate_the_code_that_names_them() {
    let rows = edges(
        "Kotlin",
        &[(
            "A.kt",
            "package p\nclass Customer\nfun use(): Any = Customer::class\nfun builtin(): Any = String::class\n",
        )],
    );
    assert_eq!(rows, want(&["use USES_TYPE Customer"]));
}

#[test]
fn constant_reads_relate_the_reader() {
    // Go: the same package, or a package through its import.
    let rows = edges(
        "Go",
        &[
            ("go.mod", "module example.invalid/m\n\ngo 1.22\n"),
            ("a/a.go", "package a\n\nconst Limit = 3\n\nvar Mutable = 1\n\ntype Cfg struct{ Limit int }\n"),
            (
                "b/b.go",
                "package b\n\nimport \"example.invalid/m/a\"\n\nconst Own = 1\n\nfunc Uses() int { return Limit + Own + a.Mutable }\n\nfunc Qualified() int { return a.Limit }\n\nfunc Key() a.Cfg { return a.Cfg{Limit: 2} }\n\nfunc Shadow() int { Own := 2; return Own }\n",
            ),
        ],
    );
    assert_eq!(
        rows,
        want(&["Qualified READS_FIELD Limit", "Uses READS_FIELD Own"])
    );

    // TypeScript: a direct import, a barrel and a namespace import.
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const MAX_ITEMS = 10;\nexport const OTHER = 1;\nexport let mutable = 2;\n"),
            ("src/d.ts", "export const NOT_IMPORTED = 3;\n"),
            ("src/index.ts", "export { MAX_ITEMS, OTHER } from \"./c\";\n"),
            (
                "src/u.ts",
                "import { MAX_ITEMS } from \"./index\";\nimport * as ns from \"./c\";\nimport { mutable } from \"./c\";\nexport function reads() { return MAX_ITEMS + ns.OTHER + mutable; }\nexport function shadow() { const MAX_ITEMS = 1; return MAX_ITEMS; }\nexport function param(MAX_ITEMS: number) { return MAX_ITEMS; }\nexport function prop(o: any) { return o.MAX_ITEMS + { MAX_ITEMS: 2 }.MAX_ITEMS; }\nexport function unimported() { return NOT_IMPORTED; }\n",
            ),
        ],
    );
    assert_eq!(
        rows,
        want(&["reads READS_FIELD MAX_ITEMS", "reads READS_FIELD OTHER"])
    );

    // Java and C#: through the owner, or bare inside it.
    let rows = edges(
        "Java",
        &[
            (
                "p/Customer.java",
                "package p;\npublic class Customer {\n  public static final int MAX = 3;\n  public static int counter = 0;\n  int limit() { return MAX; }\n}\n",
            ),
            (
                "p/Order.java",
                "package p;\npublic class Order {\n  int limit() { return Customer.MAX + Customer.counter; }\n}\n",
            ),
        ],
    );
    assert_eq!(
        rows,
        want(&[
            "Customer.limit READS_FIELD Customer.MAX",
            "Order.limit READS_FIELD Customer.MAX",
        ])
    );
    let rows = edges(
        "C#",
        &[(
            "A.cs",
            "namespace S {\n  public class Customer { public const int Max = 3; public static readonly int Min = 1; public int Plain; }\n  public class Order { int Limit() { return Customer.Max + Customer.Min + new Customer().Plain; } }\n}\n",
        )],
    );
    assert_eq!(
        rows,
        want(&[
            "Order.Limit READS_FIELD Customer.Max",
            "Order.Limit READS_FIELD Customer.Min",
        ])
    );
}

// Masked string bodies are not always character boundaries of the source.
#[test]
fn non_ascii_text_beside_members_is_read_safely() {
    let rows = edges(
        "Scala",
        &[(
            "a.scala",
            "class Customer\nclass Order {\n  val label: String = \"Größe ünd Maß\"\n  var buyer: Customer = null\n}\n",
        )],
    );
    assert_eq!(rows, want(&["Order USES_TYPE Customer"]));
    let rows = edges(
        "Python",
        &[(
            "a.py",
            "class Customer:\n    pass\n\n\nclass Order:\n    note: str = \"Größe\"  # ünd\n    buyer: Customer  # Maß\n",
        )],
    );
    assert_eq!(rows, want(&["Order USES_TYPE Customer"]));
}

// An annotation type in another package is reached through its import.
#[test]
fn an_imported_java_annotation_type_relates_its_users() {
    let rows = edges(
        "Java",
        &[
            ("src/lombok/NonNull.java", "package lombok;\npublic @interface NonNull {}\n"),
            (
                "src/lombok/handlers/Handle.java",
                "package lombok.handlers;\nimport lombok.NonNull;\npublic class Handle {\n  @NonNull\n  private String field;\n  @Unknown\n  public void run() {}\n}\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["Handle.field USES_TYPE NonNull"]));
}

#[test]
fn java_enum_reads_respect_the_owner_and_shadowing() {
    let rows = edges(
        "Java",
        &[
            (
                "p/Role.java",
                r#"package p;
public enum Role {
    Viewer(1), Admin(2) { public String label() { return "Admin"; } }, Unused(3);
    static int mutable;
    Role(int code) {}
    Object first() { return Viewer; }
    Object shadow(Object Viewer) { return Viewer; }
}"#,
            ),
            (
                "p/Access.java",
                r#"package p;
enum Other { Viewer }
class Access {
    Object view() { return Role.Viewer; }
    Object admin() { return Role.Admin; }
    Object qualified() { return p.Role.Viewer; }
    Object unrelated() { return other.Role.Viewer; }
    int mutable() { return Role.mutable; }
    Object shadow(Other Role) { return Role.Viewer; }
    String text() { return "Role.Unused"; }
}"#,
            ),
        ],
    );
    assert_eq!(
        rows,
        want(&[
            "Role.first READS_FIELD Role.Viewer",
            "Access.view READS_FIELD Role.Viewer",
            "Access.view USES_TYPE Role",
            "Access.admin READS_FIELD Role.Admin",
            "Access.admin USES_TYPE Role",
            "Access.qualified READS_FIELD Role.Viewer",
            "Access.qualified USES_TYPE Role",
        ])
    );
}

#[test]
fn java_enum_names_follow_the_selector_import_or_constant_body() {
    let rows = edges(
        "Java",
        &[
            (
                "café/Role.java",
                r#"package café;
public enum Role {
    Viewer,
    Admin {
        Role Viewer() { return Viewer; }
        Object other() { return Viewer; }
        Role local(Role Viewer) { return Viewer; }
    },
    Quiet { Role Viewer() { return null; } },
    Limited { int Viewer; int hidden() { return Viewer; } }, Unused
}"#,
            ),
            (
                "ui/Access.java",
                r#"package ui;
import café.Role;
import static café.Role.Viewer;
enum Other { Viewer }
class Access {
    Object qualified() { return café.Role.Viewer; }
    Object wrong() { return thé.Role.Viewer; }
    Object imported() { return Viewer; }
    Object hidden(Object Viewer) { return Viewer; }
    int arrow(Role r) { return switch (r) { case Viewer -> 1; default -> 0; }; }
    int colon(Role r) { switch (r) { case Admin: return 1; default: return 0; } }
    int local() { Other r = null; return switch (r) { case Viewer -> 1; }; }
    Other current() { return null; }
    int unknown() { return switch (current()) { case Viewer -> 1; }; }
    static final int LIMIT = 1;
    int number(int n) { return switch (n) { case LIMIT -> 1; default -> 0; }; }
}
class Shadow {
    int Viewer;
    int field() { return Viewer; }
}"#,
            ),
            (
                "ui/Unknown.java",
                r#"package ui;
class Unknown {
    int test(Missing r) { switch (r) { case Viewer: return 1; default: return 0; } }
}"#,
            ),
        ],
    );
    assert_eq!(
        rows,
        want(&[
            "Access.qualified USES_TYPE Role",
            "Access.qualified READS_FIELD Role.Viewer",
            "Access.imported READS_FIELD Role.Viewer",
            "Access.arrow READS_FIELD Role.Viewer",
            "Access.colon READS_FIELD Role.Admin",
            "Access.local READS_FIELD Other.Viewer",
            "Access.number READS_FIELD Access.LIMIT",
            "Role.Admin.Viewer READS_FIELD Role.Viewer",
            "Role.Admin.other READS_FIELD Role.Viewer",
        ])
    );
}

#[test]
fn java_enum_reads_include_unicode_names_and_keep_ordinary_constants() {
    let rows = edges(
        "Java",
        &[(
            "Role.java",
            r#"enum Role {
    管理員, Viewer, Unused;
    static final int KEY = 1;
    int f(int n) { switch (n) { case KEY: return 1; default: return 0; } }
    Role current() { return this; }
    int unknown() { return switch (current()) { case Viewer -> 1; default -> 0; }; }
}
class Access {
    Object pick() { return Role.管理員; }
}"#,
        )],
    );
    assert_eq!(
        rows,
        want(&[
            "Access.pick USES_TYPE Role",
            "Access.pick READS_FIELD Role.管理員",
            "Role.f READS_FIELD Role.KEY",
        ])
    );
}

#[test]
fn java_switch_labels_use_the_selector_scope() {
    let rows = edges(
        "Java",
        &[(
            "Role.java",
            r#"enum Role {
    Viewer, Admin {
        int rank() { return switch (this) { case Viewer -> 1; default -> 0; }; }
        int check() { switch (this) { case Viewer: return 1; default: return 0; } }
        // An unresolved label on another receiver must not bind to Role.
        class Nested {
            int unknown() { return switch (this) { case Viewer -> 1; default -> 0; }; }
        }
    }, Unused;
    int self() { return switch (this) { case Viewer -> 1; default -> 0; }; }
}
enum Other { Viewer }
class Access {
    int field() { switch (role) { case Viewer: return 1; default: return 0; } }
    int explicit(Other role) { return switch (this.role) { case Admin -> 1; default -> 0; }; }
    int local(Other role) { return switch (role) { case Viewer -> 1; }; }
    int shadow(Role r, int Viewer) { return switch (r) { case Viewer -> 1; default -> Viewer; }; }
    int boxed(Character c) { return switch (c) { case KEY -> 1; default -> 0; }; }
    int hidden(Character c) { final char KEY = 'z'; return switch (c) { case KEY -> 1; default -> 0; }; }
    Role role;
    static final char KEY = 'a';
}"#,
        )],
    );
    let reads: Vec<_> = rows
        .into_iter()
        .filter(|r| r.contains(" READS_FIELD "))
        .collect();
    assert_eq!(
        reads,
        want(&[
            "Role.Admin.rank READS_FIELD Role.Viewer",
            "Role.Admin.check READS_FIELD Role.Viewer",
            "Role.self READS_FIELD Role.Viewer",
            "Access.field READS_FIELD Role.Viewer",
            "Access.explicit READS_FIELD Role.Admin",
            "Access.local READS_FIELD Other.Viewer",
            "Access.shadow READS_FIELD Role.Viewer",
            "Access.boxed READS_FIELD Access.KEY",
        ])
    );
}

// A typed local hides a class constant; a `return` before the name is a read.
#[test]
fn a_typed_local_hides_a_class_constant() {
    let rows = edges(
        "Java",
        &[(
            "p/Box.java",
            "package p;\npublic class Box {\n  static final int LIMIT = 3;\n  int hidden() { int LIMIT = 2; return LIMIT; }\n  int each(int[] xs) { for (int LIMIT : xs) { return LIMIT; } return 0; }\n  int read() { return LIMIT; }\n}\n",
        )],
    );
    assert_eq!(rows, want(&["Box.read READS_FIELD Box.LIMIT"]));
    let rows = edges(
        "C#",
        &[(
            "A.cs",
            "namespace S {\n  public class Box {\n    public const int Limit = 3;\n    int Hidden() { var x = 1; int Limit = 2; return Limit + x; }\n    int Read() { return Limit; }\n  }\n}\n",
        )],
    );
    assert_eq!(rows, want(&["Box.Read READS_FIELD Box.Limit"]));
}

// An aliased import reads the exported member, not a constant of its local name.
#[test]
fn an_aliased_constant_import_reads_the_exported_member() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\nexport const OTHER = 2;\n"),
            (
                "src/u.ts",
                "import { LIMIT as OTHER } from \"./c\";\nexport function read() { return OTHER; }\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["read READS_FIELD LIMIT"]));
}

// A Go qualifier names the imported package's type, never a local one.
#[test]
fn a_qualified_go_field_type_resolves_through_its_import() {
    let rows = edges_shown(
        "Go",
        &[
            ("go.mod", "module example.invalid/m\n\ngo 1.22\n"),
            ("other/other.go", "package other\n\ntype Customer struct{}\n"),
            (
                "shop/shop.go",
                "package shop\n\nimport \"example.invalid/m/other\"\n\ntype Customer struct{}\n\ntype Order struct {\n\tBuyer *other.Customer\n}\n\ntype Local struct {\n\tBuyer Customer\n}\n",
            ),
        ],
        true,
    );
    assert_eq!(
        rows,
        want(&[
            "Local USES_TYPE shop/shop.go:Customer",
            "Order USES_TYPE other/other.go:Customer",
        ])
    );
}

// Comparisons, ternaries, coalescing and arrows before a name are reads.
#[test]
fn operators_before_a_constant_are_reads() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\n"),
            (
                "src/u.ts",
                "import { LIMIT } from \"./c\";\nexport function gt(n: number) { return n > LIMIT; }\nexport function tern(ok: boolean) { return ok ? LIMIT : 0; }\nexport function coalesce(x?: number) { return x ?? LIMIT; }\nexport function arrow() { const f = () => LIMIT; return f(); }\nexport function generic() { const m: Map<string, number> = new Map(); return m.size + LIMIT; }\n",
            ),
        ],
    );
    assert_eq!(
        rows,
        want(&[
            // The arrow function is its own local declaration.
            "coalesce READS_FIELD LIMIT",
            "f READS_FIELD LIMIT",
            "generic READS_FIELD LIMIT",
            "gt READS_FIELD LIMIT",
            "tern READS_FIELD LIMIT",
        ])
    );
    // A generic, array or nullable type before the name declares a local.
    let rows = edges(
        "C#",
        &[(
            "A.cs",
            "namespace S {\n  public class Box {\n    public const int Limit = 3;\n    int A() { List<int> Limit = null; return 0; }\n    int B() { int[] Limit = null; return 0; }\n    int C() { int? Limit = null; return Limit ?? 0; }\n    int D(bool ok) { return ok ? Limit : 0; }\n  }\n}\n",
        )],
    );
    assert_eq!(rows, want(&["Box.D READS_FIELD Box.Limit"]));
}

// Non-ASCII text before a qualified read or a local never splits a character.
#[test]
fn non_ascii_text_before_a_constant_is_read_safely() {
    let rows = edges(
        "Java",
        &[(
            "p/Box.java",
            "package p;\npublic class Box {\n  static final int LIMIT = 3;\n  int a() { int x = Größe.LIMIT; return x; }\n  int b() { Façade LIMIT = null; return 0; }\n  int c() { return Box.LIMIT; }\n}\n",
        )],
    );
    assert_eq!(rows, want(&["Box.c READS_FIELD Box.LIMIT"]));
}

// A JavaScript namespace import reads the constant; a parameter of the same
// name as the namespace hides it.
#[test]
fn namespace_reads_respect_javascript_imports_and_shadowing() {
    let rows = edges(
        "JavaScript",
        &[
            ("src/constants.js", "export const LIMIT = 1;\n"),
            (
                "src/u.js",
                "import * as ns from \"./constants.js\";\nexport function read() { return ns.LIMIT; }\nexport function hidden(ns) { return ns.LIMIT; }\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["read READS_FIELD LIMIT"]));
}

// A closure reads the parameter it captures, not the imported constant.
#[test]
fn a_captured_parameter_hides_the_constant() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\n"),
            (
                "src/u.ts",
                "import { LIMIT } from \"./c\";\nexport function outer(LIMIT: number) { const f = () => LIMIT; return f; }\nexport function plain() { const g = () => LIMIT; return g; }\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["g READS_FIELD LIMIT"]));
}

// A local of a sibling closure does not hide the constant from another one.
#[test]
fn a_sibling_closure_local_does_not_hide_the_constant() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\n"),
            (
                "src/u.ts",
                "import { LIMIT } from \"./c\";\nexport function outer() { const local = () => { const LIMIT = 2; return LIMIT; }; const f = () => LIMIT; return [local, f]; }\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["f READS_FIELD LIMIT"]));
}

// A decorator reached through a namespace import relates its declaration.
#[test]
fn a_namespaced_decorator_relates_its_declaration() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/decorators.ts", "export function Log(target: any): any { return target; }\n"),
            (
                "src/svc.ts",
                "import * as dec from \"./decorators\";\n@dec.Log\nexport class C {}\n@dec.Missing\nexport class D {}\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["C CALLS Log"]));
}

// An annotation on a declaration does not reach a member written on its line.
#[test]
fn a_same_line_annotation_belongs_to_its_own_declaration() {
    let rows = edges(
        "Java",
        &[
            ("p/Mark.java", "package p;\npublic class Mark {}\n"),
            ("p/Other.java", "package p;\npublic class Other {}\n"),
            (
                "p/C.java",
                "package p;\n@Mark class C { void run() {} @Other void walk() {} }\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["C USES_TYPE Mark", "C.walk USES_TYPE Other"]));
}

// Braces inside an annotation's arguments do not cut the annotation off.
#[test]
fn an_annotation_with_braced_arguments_still_relates() {
    let rows = edges(
        "Java",
        &[
            ("p/Marks.java", "package p;\npublic class Marks {}\n"),
            ("p/Above.java", "package p;\npublic class Above {}\n"),
            (
                "p/C.java",
                "package p;\npublic class C {\n  @Above\n  @Marks({\"a\"}) void m() {}\n}\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["C.m USES_TYPE Above", "C.m USES_TYPE Marks"]));
}

// A regular expression literal reads no constant named like its text.
#[test]
fn a_regexp_literal_is_no_constant_read() {
    let rows = edges(
        "JavaScript",
        &[(
            "src/m.js",
            "export const ERROR = 'error';\nexport function matches(s) { return /ERROR/.test(s); }\nexport function reads() { const n = 4 / 2; return ERROR + n / 1; }\n",
        )],
    );
    assert_eq!(rows, want(&["reads READS_FIELD ERROR"]));
}

// A decorator parameter of an enclosing function hides the imported one.
#[test]
fn a_decorator_parameter_hides_the_import() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/deco.ts", "export function Log(target: any): any { return target; }\n"),
            (
                "src/svc.ts",
                "import { Log } from \"./deco\";\nexport function wrap(Log: any) {\n  @Log\n  class C {}\n  return C;\n}\n@Log\nexport class D {}\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["D CALLS Log"]));
}

// A template substitution reads its constant; JSX closing tags are no
// regular expressions.
#[test]
fn template_substitutions_and_jsx_tags_keep_their_reads() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\nexport const A = 2;\n"),
            (
                "src/u.tsx",
                "import { LIMIT, A } from \"./c\";\nexport function label() { return `n=${LIMIT} \\`x\\``; }\nexport function cells() { return <tr><td>{A}</td><td>{LIMIT}</td></tr>; }\nexport function tags() { return <><Foo a={A} /><Bar b={LIMIT} /></>; }\nexport function text() { return `LIMIT`; }\n",
            ),
        ],
    );
    assert_eq!(
        rows,
        want(&[
            "cells READS_FIELD A",
            "cells READS_FIELD LIMIT",
            "label READS_FIELD LIMIT",
            "tags READS_FIELD A",
            "tags READS_FIELD LIMIT",
        ])
    );
}

// An annotation type's own annotations relate it too.
#[test]
fn an_annotation_type_carries_its_own_annotations() {
    let rows = edges(
        "Java",
        &[
            ("p/Marker.java", "package p;\npublic @interface Marker {}\n"),
            (
                "p/Audited.java",
                "package p;\n@Marker\npublic @interface Audited {}\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["Audited USES_TYPE Marker"]));
}

// A decorator's name declared inside a nested helper does not hide it.
#[test]
fn a_nested_helper_binding_does_not_hide_a_decorator() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/deco.ts", "export function Log(target: any): any { return target; }\n"),
            (
                "src/svc.ts",
                "import { Log } from \"./deco\";\nexport function wrap() {\n  const helper = () => { const Log = 1; return Log; };\n  @Log\n  class C {}\n  return [C, helper];\n}\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["C CALLS Log"]));
}

// JSX text and comments in template substitutions read nothing.
#[test]
fn jsx_text_and_substitution_comments_are_no_reads() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\n"),
            (
                "src/u.tsx",
                "import { LIMIT } from \"./c\";\nexport function render() { return <p>LIMIT and more</p>; }\nexport function nested() { return <div><b>LIMIT</b>{LIMIT > 0 && <i>LIMIT</i>}</div>; }\nexport function comment() { return `${/* LIMIT */ 0}${0 // LIMIT\n}`; }\nexport const ident = <T,>(x: T): T => x;\nexport function after() { return LIMIT; }\n",
            ),
        ],
    );
    assert_eq!(
        rows,
        want(&["after READS_FIELD LIMIT", "nested READS_FIELD LIMIT"])
    );
}

// A default parameter value reads the constant.
#[test]
fn a_default_parameter_value_reads_the_constant() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\n"),
            (
                "src/u.ts",
                "import { LIMIT } from \"./c\";\nexport function read(n = LIMIT) { return n; }\nexport function hidden(a: number, LIMIT: number) { return LIMIT + a; }\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["read READS_FIELD LIMIT"]));
}

// Module code reads for the file; a typed last parameter hides the constant.
#[test]
fn module_code_reads_and_typed_parameters_hide() {
    let rows = edges_shown(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\n"),
            (
                "src/u.ts",
                "import {\n  LIMIT,\n} from \"./c\";\nexport { LIMIT as AGAIN } from \"./c\";\nconsole.log(LIMIT);\nexport default LIMIT;\n",
            ),
        ],
        true,
    );
    assert_eq!(rows, want(&["file:src/u.ts READS_FIELD src/c.ts:LIMIT"]));
    let rows = edges(
        "Java",
        &[(
            "p/Box.java",
            "package p;\npublic class Box {\n  static final int LIMIT = 3;\n  int hidden(int LIMIT) { return LIMIT; }\n  int two(String s, int LIMIT) { return LIMIT; }\n  int read() { return LIMIT; }\n}\n",
        )],
    );
    assert_eq!(rows, want(&["Box.read READS_FIELD Box.LIMIT"]));
}

// A class annotation on the line of its primary constructor does not reach
// the constructor's properties; a property's own annotation does.
#[test]
fn a_class_annotation_does_not_reach_constructor_properties() {
    let rows = edges(
        "Kotlin",
        &[(
            "A.kt",
            "package p\nannotation class Entity(val name: String)\nannotation class Id\nclass Repo\n@Entity(\"u\") class User(val repo: Repo, @Id val id: Int)\n",
        )],
    );
    assert_eq!(
        rows,
        want(&[
            "User USES_TYPE Entity",
            "User USES_TYPE Repo",
            "User.id USES_TYPE Id",
        ])
    );
}

// A field of its holder's own type relates nothing, even when another
// namespace declares a type of the same name.
#[test]
fn a_field_of_its_own_type_relates_no_namesake() {
    let rows = edges(
        "C#",
        &[(
            "A.cs",
            "namespace One { public class Mixer { public static Mixer Instance; } }\nnamespace Two { public class Mixer { public static Mixer Instance; } }\n",
        )],
    );
    assert_eq!(rows, want(&[]));
    let rows = edges(
        "Rust",
        &[(
            "src/lib.rs",
            "pub struct Node;\npub enum Tree { Leaf, Branch(Box<Tree>) }\n",
        )],
    );
    assert_eq!(rows, want(&[]));
}

// Without semicolons, module code after an import still reads for the file;
// a call whose name begins with `import` is no import.
#[test]
fn semicolon_free_module_code_reads_for_the_file() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1\n"),
            (
                "src/u.ts",
                "import {\n  LIMIT,\n} from \"./c\"\nconsole.log(LIMIT)\nimportantFn(LIMIT)\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["file:src/u.ts READS_FIELD LIMIT"]));
}

// A block-scoped local hides the constant only inside its block; the object
// of `export default` is module code, not an export list.
#[test]
fn block_locals_and_default_exports_keep_their_reads() {
    let rows = edges_shown(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\nexport const ROUTES = 2;\n"),
            (
                "src/u.ts",
                "import { LIMIT, ROUTES } from \"./c\";\nexport function read() { { let LIMIT = 2; use(LIMIT); } return LIMIT; }\nexport function inner() { if (x) { const LIMIT = 3; return LIMIT; } return 0; }\nexport default {\n  routes: ROUTES,\n};\n",
            ),
        ],
        true,
    );
    assert_eq!(
        rows,
        want(&[
            "file:src/u.ts READS_FIELD src/c.ts:ROUTES",
            "read READS_FIELD src/c.ts:LIMIT",
        ])
    );
}

// A PHP 8 catch without a variable names its type too.
#[test]
fn a_php_catch_without_a_variable_names_its_type() {
    let rows = edges(
        "PHP",
        &[(
            "src/A.php",
            "<?php\nnamespace App;\nclass NotFound extends \\Exception {}\nclass Svc {\n    public function run() { try { work(); } catch (NotFound) {} }\n}\n",
        )],
    );
    assert_eq!(rows, want(&["App.Svc.run USES_TYPE App.NotFound"]));
}

// Many block-scoped declarations of a name cost one pass over the scope.
#[test]
fn many_block_locals_stay_linear() {
    let mut body = String::from("export const X = 1;\nexport function f() {\n");
    for _ in 0..5000 {
        body.push_str("{ let X = 1; }\n");
    }
    body.push_str("return X;\n}\n");
    let rows = edges("TypeScript", &[("src/a.ts", &body)]);
    assert_eq!(rows, want(&["f READS_FIELD X"]));
}

// A division after a postfix increment is no regular expression.
#[test]
fn a_division_after_a_postfix_increment_reads_the_constant() {
    let rows = edges(
        "TypeScript",
        &[(
            "src/a.ts",
            "export const LIMIT = 2;\nexport function f(n: number) { return n++ / LIMIT / 2; }\n",
        )],
    );
    assert_eq!(rows, want(&["f READS_FIELD LIMIT"]));
}

// typeof names its operand's type arguments too.
#[test]
fn typeof_names_its_type_arguments() {
    let rows = edges(
        "C#",
        &[(
            "A.cs",
            "namespace S {\n  public class Widget {}\n  public class List<T> {}\n  public class C { public object M() { return typeof(List<Widget>); } }\n}\n",
        )],
    );
    assert_eq!(rows, want(&["C.M USES_TYPE List", "C.M USES_TYPE Widget"]));
}

// A grouped local Go declaration hides the package constant.
#[test]
fn a_grouped_go_local_hides_the_constant() {
    let rows = edges(
        "Go",
        &[(
            "m/m.go",
            "package m\n\nconst LIMIT = 10\n\nfunc f() int {\n\tconst (\n\t\tLIMIT = 2\n\t)\n\treturn LIMIT\n}\n\nfunc g() int {\n\tvar (\n\t\tOther = 1\n\t\tLIMIT int\n\t)\n\treturn LIMIT + Other\n}\n\nfunc h() int { return LIMIT }\n",
        )],
    );
    assert_eq!(rows, want(&["h READS_FIELD LIMIT"]));
}

// A typed-only Go group entry, and destructured locals and parameters, hide
// the constant.
#[test]
fn typed_group_entries_and_destructuring_hide_the_constant() {
    let rows = edges(
        "Go",
        &[(
            "m/m.go",
            "package m\n\nconst LIMIT = 10\n\nfunc g() int {\n\tx := f()\n\tvar (\n\t\tLIMIT int\n\t)\n\treturn LIMIT + x\n}\n\nfunc f() int { return LIMIT }\n",
        )],
    );
    assert_eq!(rows, want(&["f READS_FIELD LIMIT"]));
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\n"),
            (
                "src/u.ts",
                "import { LIMIT } from \"./c\";\nexport function a(o: any) { const { LIMIT } = o; return LIMIT; }\nexport function b(o: any) { const [x, LIMIT] = o; return LIMIT + x; }\nexport function c({ LIMIT }: any) { return LIMIT; }\nexport function d(o: any) { const { k: LIMIT } = o; return LIMIT; }\nexport function e() { return { LIMIT }; }\nexport function g() { const v = { k: LIMIT }; return v; }\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["e READS_FIELD LIMIT", "g READS_FIELD LIMIT"]));
}

// Brackets passed to a call in an arrow body read the constant; a nested
// pattern binds it.
#[test]
fn call_arguments_read_and_nested_patterns_bind() {
    let rows = edges(
        "TypeScript",
        &[
            ("src/c.ts", "export const LIMIT = 1;\n"),
            (
                "src/u.ts",
                "import { LIMIT } from \"./c\";\nexport const h = () => f([1, LIMIT]);\nexport const k = (x: any) => g(x, { a: LIMIT }, [LIMIT]);\nexport function n(o: any) { const { a: { LIMIT } } = o; return LIMIT; }\nexport const p = ([LIMIT]: number[]) => LIMIT;\n",
            ),
        ],
    );
    assert_eq!(rows, want(&["h READS_FIELD LIMIT", "k READS_FIELD LIMIT"]));
}

// A Go local is in force after its declaration; a Python parameter hides a
// decorator of the same name; deeply nested templates are read safely.
#[test]
fn go_declaration_order_python_decorator_parameter_and_deep_templates() {
    let rows = edges(
        "Go",
        &[(
            "m/m.go",
            "package m\n\nconst LIMIT = 10\n\nfunc f() int { n := LIMIT; LIMIT := 2; return n + LIMIT }\n",
        )],
    );
    assert_eq!(rows, want(&["f READS_FIELD LIMIT"]));
    let rows = edges(
        "Python",
        &[(
            "svc.py",
            "def log(fn):\n    return fn\n\n\ndef wrap(log):\n    @log\n    def inner():\n        pass\n    return inner\n\n\n@log\ndef top():\n    pass\n",
        )],
    );
    assert_eq!(rows, want(&["top CALLS log"]));
    let mut deep = String::from("export const LIMIT = 1;\nexport function f() { return ");
    deep.push_str(&"`${".repeat(1000));
    deep.push_str("LIMIT");
    deep.push_str(&"}`".repeat(1000));
    deep.push_str("; }\n");
    let _ = edges("TypeScript", &[("src/a.ts", &deep)]);
}

// A method decorated by a module function of its own name calls that
// function: the class body binds the method only once its definition ran.
#[test]
fn a_method_decorated_by_its_namesake_calls_the_module_function() {
    let rows = edges(
        "Python",
        &[(
            "svc.py",
            "def tracked(fn):\n    return fn\n\n\nclass C:\n    @tracked\n    def tracked(self):\n        pass\n",
        )],
    );
    assert_eq!(rows, want(&["C.tracked CALLS tracked"]));
}

// A scope parse that runs out of time hides every use and is reported, so
// shadowed reads never surface as edges.
#[test]
fn a_timed_out_scope_parse_reports_and_emits_no_read() {
    let mut src = String::from(
        "export const LIMIT = 1;\nexport function f(LIMIT: number) { return LIMIT; }\n",
    );
    for i in 0..2000 {
        src.push_str(&format!("export function g{i}() {{ return LIMIT; }}\n"));
    }
    let mut inv = Inventory {
        full: true,
        ..Default::default()
    };
    inv.files.push(File {
        id: "file:src/a.ts".into(),
        path: "src/a.ts".into(),
        language: "TypeScript".into(),
        content: src.into_bytes(),
        ..Default::default()
    });
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    // Only the relation phase's scope parse gets the expired budget.
    inv.files[0].facts = None;
    inv.scope_timeout = Some((1, "1us".into()));
    let mut reads = 0;
    let failures = crate::edges::signature::resolve(&inv, &mut |r| {
        reads += usize::from(r.kind == "READS_FIELD");
    });
    assert_eq!(reads, 0);
    assert!(
        failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT"
            && d.effect_on_semantic_completeness.contains("constant reads")),
        "{failures:?}"
    );
}

// A field typed through a namespace import holds the imported type, not a
// local type of the same name.
#[test]
fn a_namespace_qualified_field_type_holds_the_imported_type() {
    let rows = edges_shown(
        "TypeScript",
        &[
            ("src/customer.ts", "export class Customer {}\n"),
            (
                "src/order.ts",
                "import * as ns from './customer';\nclass Customer {}\nexport class Order {\n  buyer: ns.Customer;\n  local: Customer;\n}\n",
            ),
        ],
        true,
    );
    assert_eq!(
        rows,
        want(&[
            "Order USES_TYPE src/customer.ts:Customer",
            "Order USES_TYPE src/order.ts:Customer",
        ])
    );
}

// A parameter or result name in a Go function-typed field names no type.
#[test]
fn go_function_type_parameter_names_are_not_field_types() {
    let rows = edges(
        "Go",
        &[(
            "m/m.go",
            "package m\n\ntype Customer struct{}\ntype Invoice struct{}\ntype Order struct {\n\tF func(Customer int) (Invoice error)\n\tG func(a, b Invoice)\n\tH func(Customer, int)\n}\n",
        )],
    );
    assert_eq!(
        rows,
        want(&["Order USES_TYPE Customer", "Order USES_TYPE Invoice"])
    );
    let rows = edges(
        "Go",
        &[(
            "m/m.go",
            "package m\n\ntype Customer struct{}\ntype Order struct {\n\tF func(Customer int)\n}\n",
        )],
    );
    assert_eq!(rows, want(&[]));
}

// Restoring nested template substitutions visits each byte a fixed number
// of times, past the nesting cap too.
#[test]
fn nested_templates_cost_one_step_per_byte() {
    let depth = 1000;
    let src = format!("{}LIMIT{}", "`${".repeat(depth), "}`".repeat(depth));
    let mut masked = vec![b' '; src.len()];
    super::TEMPLATE_STEPS.with(|s| s.set(0));
    super::template(src.as_bytes(), &mut masked, 0, 0);
    let steps = super::TEMPLATE_STEPS.with(|s| s.get());
    assert!(
        steps <= 2 * src.len(),
        "{steps} steps for {} bytes",
        src.len()
    );
}
