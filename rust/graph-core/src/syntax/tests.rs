//! Exercise production parser fixtures, including languages missing from the
//! original standalone spike. The expected kinds, signatures and spans come
//! from the production fast snapshot on these inputs.
use super::*;

#[test]
fn language_matrix() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../internal/sem/testdata/langmatrix");
    for (path, language, count, kind, name, start, end) in [
        (
            "clojure/ledger.clj",
            "Clojure",
            3,
            "function",
            "ledger-add",
            5,
            6,
        ),
        (
            "clojurescript/ledger.cljs",
            "ClojureScript",
            3,
            "function",
            "ledger-add",
            5,
            6,
        ),
        ("csharp/Ledger.cs", "C#", 5, "method", "Ledger.Add", 7, 10),
        ("cue/ledger.cue", "CUE", 9, "field", "#Ledger", 3, 6),
        ("dart/ledger.dart", "Dart", 3, "method", "Ledger.add", 4, 6),
        (
            "elixir/ledger.ex",
            "Elixir",
            3,
            "method",
            "Fixtures.Ledger.add",
            4,
            6,
        ),
        ("erlang/ledger.erl", "Erlang", 4, "function", "add", 6, 7),
        ("fsharp/Ledger.fs", "F#", 4, "function", "add", 5, 6),
        (
            "groovy/Ledger.groovy",
            "Groovy",
            4,
            "method",
            "Ledger.add",
            4,
            6,
        ),
        ("haskell/Ledger.hs", "Haskell", 3, "function", "add", 6, 6),
        ("hcl/main.tf", "HCL", 3, "block", "variable.region", 1, 4),
        ("java/Ledger.java", "Java", 4, "method", "Ledger.add", 6, 8),
        ("julia/Ledger.jl", "Julia", 4, "method", "Ledgers.add", 7, 9),
        (
            "kotlin/Ledger.kt",
            "Kotlin",
            4,
            "method",
            "Ledger.add",
            4,
            6,
        ),
        ("lua/ledger.lua", "Lua", 3, "function", "Ledger.new", 2, 6),
        ("ocaml/ledger.ml", "OCaml", 5, "function", "add", 3, 3),
        ("php/Ledger.php", "PHP", 3, "method", "Ledger.add", 9, 12),
        ("r/ledger.r", "R", 3, "function", "make_ledger", 1, 3),
        (
            "scala/Ledger.scala",
            "Scala",
            4,
            "method",
            "Ledger.add",
            4,
            4,
        ),
        ("sql/ledger.sql", "SQL", 4, "function", "ledger_add", 9, 11),
        (
            "swift/Ledger.swift",
            "Swift",
            4,
            "method",
            "Ledger.add",
            6,
            8,
        ),
        ("zig/ledger.zig", "Zig", 3, "method", "Ledger.add", 6, 8),
        ("zsh/ledger.zsh", "Zsh", 2, "function", "ledger_add", 3, 6),
    ] {
        let src = std::fs::read(root.join(path)).unwrap();
        assert!(supports(language));
        let parsed = parse(path, language, &src);
        assert!(parsed.failures.is_empty(), "{path}: {:?}", parsed.failures);
        assert_eq!(
            parsed.entities.len(),
            count,
            "{path}: {:?}",
            parsed.entities
        );
        let found = parsed
            .entities
            .iter()
            .find(|e| e.name == name && e.kind == kind)
            .unwrap_or_else(|| panic!("{path}: missing {kind} {name}"));
        assert_eq!(
            (found.start_line, found.end_line),
            (start, end),
            "{path}: {name}"
        );
    }
}

#[test]
fn swift_struct_uses_class_identity_across_conditional_attributes() {
    let src = b"#if DEBUG\n@available(*, deprecated)\n#else\n@available(*, unavailable)\n#endif\npublic struct Conditional {\n public func run() {}\n}\n";
    let parsed = parse("Regression.swift", "Swift", src);
    assert!(parsed.failures.is_empty());
    tests::lookup(&parsed, "class", "Conditional");
    tests::lookup(&parsed, "method", "Conditional.run");
    let ordinary = parse(
        "Ledger.swift",
        "Swift",
        b"@available(macOS 12, *) public struct Ledger {}\n",
    );
    tests::lookup(&ordinary, "struct", "Ledger");
}

#[test]
fn nested_groovy_types_qualify_their_members_only() {
    let parsed = parse(
        "Nested.groovy",
        "Groovy",
        b"class Outer {\nclass Inner {\n  def method() { return 1 }\n}\n}\n",
    );
    tests::lookup(&parsed, "class", "Inner");
    tests::lookup(&parsed, "method", "Inner.method");
}

#[test]
fn snapshot_depth_failure_includes_the_relation_walk_once() {
    let nesting = LIMIT as usize + 4;
    let content = format!("let x = {}1{};\n", "(".repeat(nesting), ")".repeat(nesting));
    let mut file = File {
        language: "TypeScript".into(),
        path: "deep.ts".into(),
        content: content.into_bytes(),
        ..Default::default()
    };
    file.failures = parse(&file.path, &file.language, &file.content).failures;
    assert_eq!(file.failures[0].code, "E_PARSE_DEPTH_EXCEEDED");
    assert!(!file.failures[0].detail.contains("relation construction"));
    js_scopes::check_truncation(&mut file);
    assert_eq!(file.failures.len(), 1);
    assert!(file.failures[0].detail.contains("relation construction"));
    assert!(file.failures[0]
        .effect_on_semantic_completeness
        .contains("relation-phase scope walk"));
}

#[test]
fn java_records_and_kotlin_properties() {
    let parsed = parse(
        "Account.java",
        "Java",
        b"record Account(int age) { Account { check(age); } }",
    );
    let ctor = tests::lookup(&parsed, "method", "Account.Account");
    assert_eq!(ctor.signature, "Account");
    let parsed = parse(
        "User.kt",
        "Kotlin",
        b"data class User(\n val id: String,\n var name: String = \"A\"\n)\n",
    );
    let field = tests::lookup(&parsed, "field", "User.name");
    assert_eq!(field.signature, "name String");
    assert_eq!(field.body_hash, hash("var name: String = \"A\""));
    assert_eq!((field.start_line, field.end_line), (2, 3));
}

#[test]
fn graphql_resolvers_include_refs_and_ignore_constants() {
    let parsed = parse(
        "resolvers.ts",
        "TypeScript",
        b"export const Query = { user: getUser, disabled: true, viewer(root) {return root} };",
    );
    let names = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "graphql_resolver")
        .map(|e| e.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Query.user", "Query.viewer"]);
}

#[test]
fn graphql_constants_do_not_become_resolver_maps() {
    let parsed = parse(
        "user.resolvers.ts",
        "TypeScript",
        b"import { apiUrl } from './config'; import urlBase from './urls';
          export const Settings = { apiUrl, urlBase, url: API_URL, now: Date.now };
          export const User = { id: userResolvers.id };
          const resolvers = { Post: { author: getAuthor } };",
    );
    let names = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "graphql_resolver")
        .map(|e| e.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["User.id", "Post.author"]);
}

#[test]
fn graphql_type_maps_in_shared_resolver_modules() {
    for path in [
        "resolvers.ts",
        "UserResolver.ts",
        "userResolvers.ts",
        "resolvers/user/index.ts",
        "resolvers/types.ts",
    ] {
        let parsed = parse(path, "TypeScript",
            b"const posts = async () => [];\nexport const Settings = { url: API_URL, now: Date.now };\nexport const User = { posts, id: getId, name: user.name };");
        let names = parsed
            .entities
            .iter()
            .filter(|e| e.kind == "graphql_resolver")
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["User.id", "User.name", "User.posts"], "{path}");
    }
}

#[test]
fn graphql_shorthand_imports_use_resolver_context() {
    let unrelated=parse("user.resolvers.ts","TypeScript",b"import { apiUrl, timeout } from './urls'; import { locale } from './api'; export const Settings = { apiUrl, timeout }; export const Defaults = { apiUrl, locale };");
    assert!(!unrelated
        .entities
        .iter()
        .any(|e| e.kind == "graphql_resolver"));
    let parsed = parse("src/resolvers.ts","TypeScript",b"import { author, posts } from './fields'; import { apiUrl, isEnabled } from './config'; export const User = { author, posts }; export const Settings = { apiUrl, isEnabled };");
    let names: Vec<_> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "graphql_resolver")
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, ["User.author", "User.posts"]);
}

#[test]
fn graphql_registered_type_map_preserves_shorthand_registration() {
    for (path, source) in [
        ("src/schema.ts","const User = { id: u => u.id }; export const resolvers: Resolvers = { User };"),
        ("src/server.ts","const User: UserResolvers<Ctx> = { id: u => u.id }; const resolvers: GQL.Resolvers<Ctx> = { User };"),
        ("src/schema.ts","const User = { id: u => u.id }; const resolvers = { Query: { user: getUser, users: listUsers }, User };"),
        ("src/server.ts","const User = { id: u => u.id }; const resolvers = { User: User };"),
        ("src/resolvers.ts","const id = async (p: User): Promise<Post[]> => p.id; export const User = { id };"),
        ("src/resolvers.ts","const id: Resolver = (p: User) => p.id; export const User = { id };"),
        ("src/resolvers.ts","import { getId as id } from './users'; export const User = { id };"),
        (
            "src/resolvers.ts",
            "export const User = { id: user => user.id }; export const resolvers = { User };",
        ),
        (
            "src/resolvers.ts",
            "const Fields = { id: u => u.id }; export const User = { id: Fields.id }; export const resolvers = { User };",
        ),
        (
            "src/server.ts",
            "const User = { id: user => user.id }; const resolvers = { Query, User };",
        ),
    ] {
        let parsed = parse(path, "TypeScript", source.as_bytes());
        assert!(
            parsed
                .entities
                .iter()
                .any(|e| e.kind == "graphql_resolver" && e.name == "User.id"),
            "{path}"
        );
    }
}

#[test]
fn sql_ddl_between_policies_and_copy_rows() {
    let parsed=parse("schema.sql","SQL",b"CREATE POLICY read ON x USING (v = 'a;b');\nCOPY data FROM stdin;\n1\t'unterminated\n\\.\nCREATE TABLE tail (id integer);\n");
    assert!(parsed.failures.is_empty(), "{parsed:?}");
    assert_eq!(tests::lookup(&parsed, "table", "tail").start_line, 5);
    assert_eq!(
        tests::lookup(&parsed, "policy", "read").signature,
        "CREATE POLICY read ON x USING (v = 'a;b')"
    );
}

#[test]
fn java_anonymous_member_keeps_declaring_owner() {
    let source = b"class A { static final Adapter X = new Adapter(){\n@Override public int read(){return 1;}\n}; }";
    let parsed = parse("A.java", "Java", source);
    assert_eq!(tests::lookup(&parsed, "method", "A.read").start_line, 2);
    tests::lookup(&parsed, "field", "A.X");
}

#[test]
fn flow_javascript_routes_to_tsx_and_retains_source_offsets() {
    let source = b"// @noflow\nexport opaque type Lane: number = number;\ntype T<+S> = {+v: S, ...};\nexport function load(x: ?Lane): Lane {return x || 0;}\n";
    assert!(flow::detected(source));
    assert!(!flow::detected(b"const flow = () => 'no';"));
    assert_eq!(flow::mask(source).len(), source.len());
    let parsed = parse("example.js", "JavaScript", source);
    assert!(parsed.failures.is_empty(), "{parsed:?}");
    assert_eq!(
        tests::lookup(&parsed, "type", "Lane").signature,
        "type Lane: number = number"
    );
    tests::lookup(&parsed, "field", "T.v");
    assert_eq!(tests::lookup(&parsed, "function", "load").start_line, 4);
}

#[test]
fn proto2_invalid_group_tags_retain_error_recovery() {
    for tag in ["0", "0x0", "00", "08"] {
        let src=format!("syntax = \"proto2\";\nmessage Outer {{ optional group Bad = {tag} {{ required string value = 2; }} }}\n");
        let parsed = parse_proto("invalid.proto", src.as_bytes());
        assert!(!parsed.failures.is_empty(), "{tag} {parsed:?}");
        assert_eq!(parsed.entities.len(), 1);
        tests::lookup(&parsed, "message", "Outer");
    }
}

#[test]
fn objc_typedef_uses_declarator_and_keeps_struct_fields() {
    let source = b"typedef struct {int v;} A, B;\ntypedef struct Node {int q;} NodeAlias;\ntypedef NSInteger MyInt;\ntypedef int (*FnPtr)(int);\n";
    let p = parse("aliases.m", "Objective-C", source);
    assert_eq!(p.entities.len(), 7);
    for name in ["B", "NodeAlias", "MyInt", "FnPtr"] {
        tests::lookup(&p, "type", name);
    }
    tests::lookup(&p, "struct", "Node");
    tests::lookup(&p, "field", "B.v");
    tests::lookup(&p, "field", "Node.q");
}

#[test]
fn dart_modifiers_and_lua_qualified_names() {
    let p = parse(
        "client.dart",
        "Dart",
        b"final class C {}\nabstract interface class Client {\nvoid close();\n}\n",
    );
    assert!(p.failures.is_empty());
    assert_eq!(tests::lookup(&p, "class", "C").signature, "class C");
    assert_eq!(tests::lookup(&p, "method", "Client.close").start_line, 3);
    let p = parse(
        "auth.lua",
        "Lua",
        b"function User:run()\nend\nfunction A.\nB()\nend\n",
    );
    tests::lookup(&p, "function", "User.run");
    tests::lookup(&p, "function", "A.B");
}

#[test]
fn postgres_constraint_names_and_malformed_clauses() {
    let valid="CREATE TABLE t (id int, CONSTRAINT valid$检查1 CHECK (id > 0), label text, PRIMARY KEY (id, label));";
    let p = parse("schema.sql", "SQL", valid.as_bytes());
    assert!(p.failures.is_empty(), "{p:?}");
    tests::lookup(&p, "table", "t");
    for invalid in [
        "CREATE TABLE t (id bigint GENERATED BY DEFAULT AS IDENTITY (START WITH 7;",
        "CREATE TABLE t (id int, CONSTRAINT positive CHECK (id > 0;",
    ] {
        let p = parse("invalid.sql", "SQL", invalid.as_bytes());
        assert!(!p.failures.is_empty(), "{p:?}");
        tests::lookup(&p, "table", "t");
    }
}

#[test]
fn go_126_new_expression_preserves_recovery_diagnostics() {
    let source = b"package p\nfunc call() *int { return new(g()) }\n";
    let p = parse("new.go", "Go", source);
    assert!(p.failures.is_empty());
    assert_eq!(p.warnings[0].code, "W_GO_GRAMMAR_GAP");
    tests::lookup(&p, "function", "call");

    let source =
        b"package p\nfunc before() {}\nvar f = new(func() int { return 1 }())\nfunc after() {}\n";
    let p = parse("new.go", "Go", source);
    assert!(p.warnings.is_empty());
    assert!(p.failures[0]
        .detail
        .contains("recovered no symbol for after"));
    tests::lookup(&p, "function", "before");

    let p = parse("invalid.go", "Go", b"package p\nfunc f( {return new(1)}\n");
    assert!(p.warnings.is_empty());
    assert_eq!(p.failures[0].code, "E_PARSE_ERROR");
}

#[test]
fn fsharp_interpolated_literals_and_nested_let_bindings() {
    let p = parse(
        "example.fs",
        "F#",
        br####"module Example

let host x =
    let empty = ""
    let raw = $$"""{{x}}"""
    let text = $@"Hello {x}"
    let escaped = $"{{x}}"
    text

let tail x = x
"####,
    );
    assert!(p.failures.is_empty(), "{p:?}");
    assert_eq!(p.entities.len(), 3);
    tests::lookup(&p, "function", "host");
    tests::lookup(&p, "function", "tail");
    let p = parse(
        "example.fs",
        "F#",
        b"module Example\n\nlet run (x: int) =\n    let Json = box x in Json.serialize(x)\n",
    );
    assert!(!p.entities.iter().any(|e| e.name == "Json"));
}

#[test]
fn r_chains_and_haskell_class_members() {
    let p = parse(
        "app.R",
        "R",
        b"x <- y <- z <- function() 1\nPerson <- R6::R6Class(\"Person\")\n",
    );
    for name in ["x", "y", "z"] {
        tests::lookup(&p, "function", name);
    }
    tests::lookup(&p, "class", "Person");
    let p = parse(
        "App.hs",
        "Haskell",
        b"module App where\nclass Renderable a where\n  render :: a -> String\n",
    );
    tests::lookup(&p, "class", "Renderable");
    tests::lookup(&p, "method", "Renderable.render");
}
