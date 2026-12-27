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
            5,
            "method",
            "Ledger.add",
            4,
            6,
        ),
        ("lua/ledger.lua", "Lua", 3, "function", "Ledger.new", 2, 6),
        ("ocaml/ledger.ml", "OCaml", 5, "function", "add", 3, 3),
        (
            "php/Ledger.php",
            "PHP",
            4,
            "method",
            "Fixtures.Ledger.add",
            9,
            12,
        ),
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
        if language == "Kotlin" {
            tests::lookup(&parsed, "method", "Ledger.constructor");
        }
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

#[test]
fn php_grouped_import_trailing_commas_preserve_spans_and_other_errors() {
    let src = br"<?php
use Good\{Item, /* comment */};
use Good\{More, function load, const Flag as Enabled,};
use function Good\Tools\{helper,};
function run() { new Item(); }";
    let parsed = parse("group.php", "PHP", src);
    assert!(parsed.failures.is_empty(), "{parsed:?}");
    let run = tests::lookup(&parsed, "function", "run");
    assert_eq!(run.start_line, 5);
    assert_eq!(
        &src[run.source_start_byte..run.source_end_byte],
        b"function run() { new Item(); }"
    );

    for input in [
        r"<?php use Good\{Item,,};",
        r"<?php use Good\{,};",
        r"<?php use Good\{Item as ,};",
    ] {
        let invalid = parse("group.php", "PHP", input.as_bytes());
        assert!(
            invalid.failures.iter().any(|d| d.code == "E_PARSE_ERROR"),
            "{input}: {invalid:?}"
        );
    }
    let unrelated = parse(
        "group.php",
        "PHP",
        br"<?php use Good\{Item,};
function broken( {}",
    );
    assert!(
        unrelated
            .failures
            .iter()
            .any(|d| d.code == "E_PARSE_ERROR" && d.detail.contains("line 2")),
        "{unrelated:?}"
    );
}

#[test]
fn dart_alias_extension_and_constructor_names() {
    let parsed = parse(
        "model.dart",
        "Dart",
        br#"typedef Callback = void Function(int value);
typedef int Legacy(int value);
extension Extras on String {
  String trimExtra() => trim();
}
class Model {
  Model();
  Model.named();
  const Model.empty();
  factory Model.make() => Model.named();
  Model.init() {}
}
"#,
    );
    assert!(parsed.failures.is_empty(), "{parsed:?}");
    for ty in ["Callback", "Legacy", "Extras"] {
        tests::lookup(&parsed, "type", ty);
    }
    for member in [
        "Extras.trimExtra",
        "Model.Model",
        "Model.named",
        "Model.empty",
        "Model.make",
        "Model.init",
    ] {
        tests::lookup(&parsed, "method", member);
    }
    assert_eq!(parsed.entities.len(), 10);
}

#[test]
fn perl_statement_package_ends_at_the_next_declaration_or_block() {
    let parsed = parse(
        "lib.pm",
        "Perl",
        br#"package Outer::One;
sub first { 1 }
package Inner { sub scoped { 2 } }
sub after { 3 }
package Outer::Two;
sub first { 4 }
"#,
    );
    assert!(parsed.failures.is_empty(), "{parsed:?}");
    for name in [
        "Outer::One.first",
        "Inner.scoped",
        "Outer::One.after",
        "Outer::Two.first",
    ] {
        tests::lookup(&parsed, "function", name);
    }
}

fn parse_fixture(lang: &str, src: &str) -> Parsed {
    if matches!(lang, "C" | "C++") {
        c_family::parse(&File {
            language: lang.into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        })
    } else {
        parse("fixture", lang, src.as_bytes())
    }
}

#[test]
fn module_references_require_static_syntax() {
    for (path, language, source) in [
        (
            "main.sh",
            "Bash",
            r#"# source bad.sh
source "$DIR/tool.sh"
echo './bad.sh'
"#,
        ),
        (
            "main.ex",
            "Elixir",
            r#"# alias Foo.Tools
IO.puts("alias Bad")
"#,
        ),
        (
            "main.dart",
            "Dart",
            r#"// import 'bad.dart';
void run() {}
"#,
        ),
        (
            "main.lua",
            "Lua",
            r#"-- require('bad')
local x = require(name)
local s = "require 'bad'"
"#,
        ),
        (
            "main.pl",
            "Perl",
            r#"# use Wrong::Package;
sub f { return 'Foo::ping()' }
"#,
        ),
    ] {
        let parsed = parse(path, language, source.as_bytes());
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        let sites = parsed.module_sites.unwrap();
        assert!(sites.imports.is_empty(), "{language}: {sites:?}");
        assert!(
            !sites
                .calls
                .iter()
                .any(|call| call.script || call.name.contains("ping")),
            "{language}: {sites:?}"
        );
    }
}

#[test]
fn valid_syntax_keeps_declarations() {
    let examples: &[(&str, &str, &[&str])] = &[
        ("Kotlin", "class K { fun foo() = 1 }", &["K", "K.foo"]),
        ("Kotlin", "class K { val x = 1 }", &["K", "K.x"]),
        ("Kotlin", "class K { companion object { fun foo() = 1 } }", &["K", "K.Companion", "K.Companion.foo"]),
        ("Kotlin", "class K { companion object Factory { fun foo() = 1 } }", &["K", "K.Factory", "K.Factory.foo"]),
        ("Kotlin", "class K{val x=1}", &["K", "K.x"]),
        ("Swift", "class Service { func run() async { if let x = await client.fetch() { print(x) } } }", &["Service","Service.run"]),
        ("Swift", "func run() async { if let x = await load() { print(x) } }", &["run"]),
        ("Dart", "extension type Id(int value) { int get next => value + 1; }", &["Id", "Id.next"]),
        ("Dart", "({int x, int y}) make() => (x: 1, y: 2);", &["make"]),
        ("Dart", "(int x, Map<String, int> y) values() => (1, data);", &["values"]),
        ("Dart", "(int, int) pair(int x) => (x, x);", &["pair"]),
        ("Dart", "void f() { final (a,b) = pair(1); print(a); }", &["f"]),
        ("Dart", "void f(Object x) { if (x case int n) { print(n); } }", &["f"]),
        ("Dart", "Object f(Object x) => switch (x) { int n => g(n, 2), _ => 0 };", &["f"]),
        ("Dart", "void f(Object x) { if (x case [int a, int b]) { print(a); } }", &["f"]),
        ("Dart", "String show(Object x) => switch (x) { int n => '$n', _ => '?' };", &["show"]),
        ("C#", "class extension { extension(string s) { if (s != null) { } } }", &["extension", "extension.extension"]),
        ("C#", "static class E { extension<T>(List<T> list) { public bool Empty() => list.Count == 0; } }", &["E", "E.Empty"]),
        ("C#", "public static class Extensions { extension(string text) { public int Size => text.Length; public int Count() => text.Length; } }", &["Extensions","Extensions.Size","Extensions.Count"]),
        ("Elixir", "defmodule K do\n def foo, do: 1\n defp bar do\n :ok\n end\n def echo x, do: x\n def inc(x) when is_integer(x), do: x+1\nend", &["K", "K.foo", "K.bar", "K.echo", "K.inc"]),
        ("Elixir", r#"defmodule K do
  def(
    # comment
    foo(x), do: x
  )
  defp(
    # first
    # second
    bar(x) when is_integer(x), do: x
  )
  def(
    # zero arity
    baz, do: :ok
  )
end"#, &["K", "K.foo", "K.bar", "K.baz"]),
        ("C", "struct Bits { unsigned a:3; unsigned :2; unsigned :0; unsigned b:4; };", &["Bits","Bits.a","Bits.b"]),
        ("C++", "#define REGISTER(x) int x;\nREGISTER(value)\nint after() { return 1; }", &["REGISTER","after"]),
        ("SQL", "CREATE PROCEDURE [dbo].[GetOne] @Id INT AS BEGIN SET NOCOUNT ON; SELECT * FROM [dbo].[Foo] WHERE id = @Id; END;\nGO\n", &["dbo.GetOne"]),
        ("SQL", r#"CREATE TABLE "[orders]" (id INT);"#, &["[orders]"]),
        ("SQL", "CREATE PROC [dbo].[Rank] AS BEGIN SELECT 1; END\nGO", &["dbo.Rank"]),
        ("SQL", "CREATE PROC [dbo].[Read] AS SELECT 1\nGO\n", &["dbo.Read"]),
        ("SQL", "CREATE PACKAGE p AS PROCEDURE f(x IN NUMBER, y IN OUT VARCHAR2); END p;", &["p","p.f"]),
        ("SQL", "CREATE PACKAGE BODY p AS FUNCTION f RETURN NUMBER IS BEGIN RETURN 1 + 2; END f; END p;", &["p","p.f"]),
        ("SQL", "CREATE OR REPLACE PACKAGE BODY util AS FUNCTION id(x VARCHAR2) RETURN VARCHAR2 IS BEGIN RETURN x; END id; END util;\n/", &["util","util.id"]),
        ("SQL", "CREATE VIEW v AS SELECT cardinality(ARRAY [foo]) FROM t;", &["v"]),
        ("SQL", "CREATE TABLE varchar2 (id INT);", &["varchar2"]),
        ("SQL", "CREATE PROC p AS BEGIN SELECT CASE WHEN 1=1 THEN 1 ELSE 0 END; END;", &["p"]),
        ("SQL", "CREATE PROC nested AS BEGIN BEGIN SELECT 1; END; SELECT 2; END;", &["nested"]),
        ("SQL", "CREATE TABLE people (name VARCHAR2(50));", &["people"]),
        ("SQL", "CREATE TABLE dst (id INT); MERGE INTO dst d USING src s ON d.id = s.id WHEN MATCHED THEN UPDATE SET name = s.name WHEN NOT MATCHED THEN INSERT (id) VALUES (s.id);", &["dst"]),
        ("SQL", "CREATE TABLE [dbo].[Foo] ([id] INT);\nGO\nCREATE PROCEDURE [dbo].[GetFoo] AS BEGIN SELECT * FROM [dbo].[Foo]; END;\nGO\n", &["dbo.Foo","dbo.GetFoo"]),
        ("SQL", "CREATE OR REPLACE PACKAGE pkg AS PROCEDURE get_it(x IN VARCHAR2); END pkg;\n/", &["pkg","pkg.get_it"]),
    ];
    for &(lang, src, names) in examples {
        let parsed = parse_fixture(lang, src);
        assert!(parsed.failures.is_empty(), "{src}: {:?}", parsed.failures);
        let got = parsed
            .entities
            .iter()
            .map(|e| e.name.as_str())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(got.len(), names.len(), "{src}: {got:?}");
        for name in names {
            assert!(got.contains(name), "{src}: {got:?} missing {name}");
        }
    }
}

#[test]
fn valid_syntax_does_not_hide_invalid_neighbors() {
    for (lang, src) in [
        (
            "SQL",
            "CREATE PROC Bad AS BEGIN SELECT 1;\nGO\nCREATE PROC Good AS BEGIN SELECT 2; END;",
        ),
        (
            "SQL",
            "CREATE PACKAGE p AS PROCEDURE f(x NUMBER y NUMBER); END p;",
        ),
        ("Kotlin", "class K { val x = }"),
        (
            "Dart",
            "Object f(Object x) => switch (x) { [int a int b] => 1, _ => 0 };",
        ),
        (
            "Dart",
            "Object f(Object x) => switch (x) { int n m => 1, _ => 0 };",
        ),
        (
            "Dart",
            "Object f(Object x) => switch (x) { int n => 1, 2, _ => 0 };",
        ),
        ("Dart", "extension type Id(int value) { int get next => ; }"),
        ("Dart", "(int,int) pair() => (1, 2 +);"),
        ("Dart", "(int x int y, int z) pair() => (1, 2);"),
        ("Dart", "({int x int y}) pair() => (x: 1, y: 2);"),
        ("Dart", "(int,,int) pair() => (1, 2);"),
        ("Dart", "void f() { final (a b, c) = pair(); }"),
        (
            "Dart",
            "void f(Object x) { if (x case [a b c, int d]) { print(d); } }",
        ),
        (
            "C#",
            "static class E { extension(string s) { public int Run() => ; } }",
        ),
        ("C", "struct Bits { unsigned :0; unsigned bad:; };"),
        ("C++", "REGISTER(Widget)\nint broken( {"),
        ("C++", "void f() { CALL(x) }"),
        (
            "SQL",
            "CREATE TABLE [dbo].[Foo] ([id] INT);\nGO\nSELECT * FROM ;",
        ),
        (
            "SQL",
            "MERGE INTO dst USING src ON WHEN MATCHED THEN DELETE;",
        ),
        (
            "SQL",
            "CREATE PACKAGE BODY p AS FUNCTION f RETURN NUMBER IS BEGIN RETURN 1 +; END f; END p;",
        ),
        (
            "SQL",
            "CREATE OR REPLACE PACKAGE pkg AS PROCEDURE f(); END other;\n/",
        ),
    ] {
        let parsed = parse_fixture(lang, src);
        assert!(
            parsed.failures.iter().any(|f| f.code == "E_PARSE_ERROR"),
            "{src}: {parsed:?}"
        );
    }
}

#[test]
fn valid_syntax_retains_original_source_ranges() {
    let src = b"CREATE TABLE [dbo].[Items] ([id] INT)\r\nGO\r\nCREATE PROC [dbo].[Read] AS SELECT * FROM [dbo].[Items]\r\nGO\r\n";
    let p = parse("item.sql", "SQL", src);
    assert!(p.failures.is_empty(), "{p:?}");
    let read = tests::lookup(&p, "function", "dbo.Read");
    assert_eq!(read.start_line, 3);
    assert_eq!(
        &src[read.source_start_byte..read.source_end_byte],
        b"CREATE PROC [dbo].[Read] AS SELECT * FROM [dbo].[Items]"
    );
    let src = b"CREATE PROC p AS SELECT 1;\nSELECT 2; -- note\nGO\nSELECT 3;";
    let p = parse("batch.sql", "SQL", src);
    assert!(p.failures.is_empty(), "{p:?}");
    let read = tests::lookup(&p, "function", "p");
    assert_eq!(
        &src[read.source_start_byte..read.source_end_byte],
        b"CREATE PROC p AS SELECT 1;\nSELECT 2"
    );
    let src = b"extension type Id(int value) {\n int next() => value + 1;\n}";
    let p = parse("id.dart", "Dart", src);
    assert!(p.failures.is_empty(), "{p:?}");
    let method = tests::lookup(&p, "method", "Id.next");
    assert_eq!(method.start_line, 2);
    assert_eq!(
        &src[method.source_start_byte..method.source_end_byte],
        b"int next() => value + 1;"
    );
}

// The fixture of the report: the pinned grammar reads Both, Swapped and
// Multiline as annotated expressions, without an error node.
const KOTLIN_ANNOTATED: &str = "package p

annotation class Tag(val v: String)
annotation class Other

@Tag(\"x\") @Other class Both {
    fun go(): Int = helper()
}

@Tag(\"x\") class OneArg {
    fun go1(): Int = helper()
}

@Other class OneBare {
    fun go2(): Int = helper()
}

@Other @Tag(\"x\") class Swapped {
    fun go3(): Int = helper()
}

@Tag(\"x\")
@Other
class Multiline {
    fun go4(): Int = helper()
}

class Plain {
    fun go5(): Int = helper()
}

fun helper(): Int = 1
";

// Start offsets of annotated expressions in the unrecovered parse.
fn kotlin_lost_starts(src: &[u8]) -> Vec<usize> {
    let mut parser = Parser::new(unsafe { tree_sitter_kotlin() });
    let tree = parser.parse(&super::mask::kotlin(src, false)).unwrap();
    let mut starts = Vec::new();
    let mut pending = vec![unsafe { ts_tree_root_node(tree.0) }];
    while let Some(node) = pending.pop() {
        let children = node.all_children();
        if node.ty() == b"prefix_expression"
            && children.first().is_some_and(|c| c.ty() == b"annotation")
        {
            starts.push(node.start());
            continue;
        }
        pending.extend(children);
    }
    starts.sort_unstable();
    starts
}

// One recovery pass over a fresh parse, as parse_masked runs it.
fn kotlin_recovery_pass(src: &[u8]) -> Vec<u8> {
    let mut masked = super::mask::kotlin(src, false);
    let mut parser = Parser::new(unsafe { tree_sitter_kotlin() });
    let tree = parser.parse(&masked).unwrap();
    super::mask::kotlin_lost(unsafe { ts_tree_root_node(tree.0) }, &mut masked);
    masked
}

#[test]
fn kotlin_stacked_annotations_keep_their_declaration() {
    let src = KOTLIN_ANNOTATED.as_bytes();
    assert_eq!(kotlin_lost_starts(src).len(), 3);
    let p = parse("A.kt", "Kotlin", src);
    assert!(p.failures.is_empty(), "{p:?}");
    for (class, method, start, end) in [
        ("Both", "Both.go", 6, 8),
        ("OneArg", "OneArg.go1", 10, 12),
        ("OneBare", "OneBare.go2", 14, 16),
        ("Swapped", "Swapped.go3", 18, 20),
        ("Multiline", "Multiline.go4", 22, 26),
        ("Plain", "Plain.go5", 28, 30),
    ] {
        let c = tests::lookup(&p, "class", class);
        // The span still starts at the first annotation.
        assert_eq!((c.start_line, c.end_line), (start, end), "{class}");
        tests::lookup(&p, "method", method);
    }
    assert_eq!(
        tests::lookup(&p, "class", "Both").signature,
        "@Tag(\"x\") @Other class Both"
    );
    let functions: Vec<_> = p.entities.iter().filter(|e| e.kind == "function").collect();
    assert_eq!(functions.len(), 1, "{functions:?}");
}

#[test]
fn kotlin_lone_lost_annotation_is_recovered() {
    // One annotation can also be lost, depending on what follows it: the
    // grammar reads both classes as one annotated expression.
    let src = b"package p\n@A(1) public class V\n@T class O {\n    fun g() {}\n}\n";
    assert_eq!(kotlin_lost_starts(src), vec![10]);
    let p = parse("S.kt", "Kotlin", src);
    assert!(p.failures.is_empty(), "{p:?}");
    tests::lookup(&p, "class", "V");
    let o = tests::lookup(&p, "class", "O");
    assert_eq!((o.start_line, o.end_line), (3, 5));
    tests::lookup(&p, "method", "O.g");
    assert_eq!(
        kotlin_recovery_pass(src),
        b"package p\n      public class V\n@T class O {\n    fun g() {}\n}\n"
    );
}

#[test]
fn kotlin_declaration_swallowed_from_a_later_annotation_is_recovered() {
    // The first annotation stands alone and the expression that swallows
    // the class starts at the second one.
    let src = b"package p\n\nimport q.A\n\n@TargetClass(A::class)\n@Delete\nclass TargetA\n\n@TargetClass(B::class)\n@Delete\nclass TargetB\n\n@TargetClass(C::class)\nclass TargetC {\n  @Substitute\n  fun find(): Int = 1\n}\n";
    assert!(!kotlin_lost_starts(src).is_empty());
    let p = parse("G.kt", "Kotlin", src);
    assert!(p.failures.is_empty(), "{p:?}");
    let a = tests::lookup(&p, "class", "TargetA");
    assert_eq!((a.start_line, a.end_line), (5, 7));
    tests::lookup(&p, "class", "TargetB");
    tests::lookup(&p, "class", "TargetC");
    tests::lookup(&p, "method", "TargetC.find");
}

#[test]
fn kotlin_recovery_leaves_parsed_annotations_alone() {
    for src in [
        // An annotated expression is not a declaration.
        &b"fun f() {\n    @Suppress(\"x\") @Other foo()\n}\n"[..],
        // Declarations that already parse keep every annotation.
        b"@Tag(\"x\") class One\n@A @B data class D(val x: Int)\n",
        b"class Outer {\n    @A @B fun m() {}\n    @A @B class Inner\n}\n",
        // The grammar wraps this parsed class in one annotated expression.
        b"import org.robolectric.annotation.Config\n\n@SuppressLint(\"NewApi\")\n@SuppressSignatureCheck\n@RunWith(RobolectricTestRunner::class)\n@Config(\n  sdk = [37],\n  shadows = [\n    ShadowNetwork::class,\n  ],\n)\nclass AndroidTest {\n  private val x = 1\n}\n",
        // File annotations precede a package header.
        b"@file:JvmName(\"A\")\n@file:Suppress(\"x\")\npackage p\n",
        // Labels and qualified this are not annotations.
        b"fun f() { loop@ for (i in 0..1) { this@Outer.g() } }\n",
    ] {
        assert_eq!(
            kotlin_recovery_pass(src),
            super::mask::kotlin(src, false),
            "{}",
            String::from_utf8_lossy(src)
        );
    }
    // The annotated expression in a body stays one.
    let src = b"fun f() {\n    @Suppress(\"x\") @Other foo()\n}\n";
    assert_eq!(kotlin_lost_starts(src).len(), 1);
}

#[test]
fn kotlin_annotation_runs_lead_into_declarations() {
    let src = b"@A(\"(\") @get:B @[C D] @e.F<G> public class X\n@Suppress(\"x\") foo()\n@A(1 @B class Y {}\n";
    let runs = super::mask::kotlin_runs(src);
    let text: Vec<Vec<&[u8]>> = runs
        .iter()
        .map(|(run, _)| run.iter().map(|r| &src[r.clone()]).collect())
        .collect();
    // The call is no declaration, and an unterminated argument list ends
    // its annotation without swallowing the next declaration's run.
    assert_eq!(
        text,
        vec![
            vec![&b"@A(\"(\")"[..], b"@get:B", b"@[C D]", b"@e.F<G>"],
            vec![b"@B"]
        ]
    );
}

#[test]
fn kotlin_recovery_keeps_the_first_annotation_first() {
    // The first pass blanks the annotations after the first with offsets
    // preserved, so the declaration span still starts at the first one.
    let src = KOTLIN_ANNOTATED.as_bytes();
    let masked = String::from_utf8(kotlin_recovery_pass(src)).unwrap();
    let want = KOTLIN_ANNOTATED
        .replace(
            "@Tag(\"x\") @Other class Both",
            "@Tag(\"x\")        class Both",
        )
        .replace(
            "@Other @Tag(\"x\") class Swapped",
            "@Other           class Swapped",
        )
        .replace(
            "@Tag(\"x\")\n@Other\nclass Multiline",
            "@Tag(\"x\")\n      \nclass Multiline",
        );
    assert_eq!(masked, want);
}

#[test]
fn php_enum_constant_keeps_the_enum_and_its_members() {
    let src = b"<?php\nenum Status: string {\n    case Active = 'active';\n    const LABELS = ['active' => 'On'];\n    final public const DEFAULT = self::Active;\n    public function nameFor(): string { return helper($this->value); }\n}\nclass Box {\n    const LIMIT = 3;\n}\nfunction helper(string $v): string { return $v; }\n";
    let p = parse("Status.php", "PHP", src);
    assert!(p.failures.is_empty(), "{p:?}");
    tests::lookup(&p, "enum", "Status");
    tests::lookup(&p, "field", "Status.Active");
    tests::lookup(&p, "method", "Status.nameFor");
    tests::lookup(&p, "function", "helper");
    // An enum constant has the shape of a class constant.
    let limit = tests::lookup(&p, "variable", "Box.LIMIT");
    assert_eq!(limit.signature, "LIMIT = 3");
    let labels = tests::lookup(&p, "variable", "Status.LABELS");
    assert_eq!(labels.signature, "LABELS = ['active' => 'On']");
    assert_eq!(labels.start_line, 4);
    assert_eq!(
        &src[labels.source_start_byte..labels.source_end_byte],
        b"LABELS = ['active' => 'On']"
    );
    let default = tests::lookup(&p, "variable", "Status.DEFAULT");
    assert_eq!(default.signature, "DEFAULT = self::Active");
    assert!(
        !p.entities
            .iter()
            .any(|e| e.kind == "field" && e.name != "Status.Active"),
        "{p:?}"
    );
}

#[test]
fn php_enum_mask_rewrites_only_enum_constants() {
    for src in [
        // A class constant already parses.
        &b"<?php\nclass Box {\n    const LIMIT = 3;\n}\n"[..],
        // A type without a name is no `NAME = value` element: keep the error.
        b"<?php\nenum E {\n    const string = ;\n}\n",
        // Neither is a malformed second element.
        b"<?php\nenum E {\n    const A = 1, = 2;\n}\n",
        // A variable named $enum is not a declaration.
        b"<?php\n$enum = new X(); if ($enum) { const_fn(); }\n",
        // A semicolon in a line comment ends no member.
        b"<?php\nenum E {\n    # note; const X = 1\n    case A;\n}\n",
        // Constants in a method body of an enum are not members.
        b"<?php\nenum E {\n    case A;\n    public function f() { $x = [1, 2]; }\n}\n",
    ] {
        assert_eq!(
            super::mask::php(src),
            src,
            "{}",
            String::from_utf8_lossy(src)
        );
    }
    // Several elements become one bare case and keep their declarations,
    // each with its own span, as in a class.
    let src = b"<?php\nenum E {\n    const A = 1, B = [2, 3],\n        C = 'x';\n    public function f() {}\n}\nclass K {\n    const A = 1, B = [2, 3],\n        C = 'x';\n}\n";
    let first = format!("<?php\nenum E {{\n    case  A{}\n", " ".repeat(17));
    assert!(super::mask::php(src).starts_with(first.as_bytes()));
    let p = parse("E.php", "PHP", src);
    assert!(p.failures.is_empty(), "{p:?}");
    tests::lookup(&p, "method", "E.f");
    for (name, signature, line) in [
        ("A", "A = 1", 3),
        ("B", "B = [2, 3]", 3),
        ("C", "C = 'x'", 4),
    ] {
        let enum_const = tests::lookup(&p, "variable", &format!("E.{name}"));
        let class_const = tests::lookup(&p, "variable", &format!("K.{name}"));
        assert_eq!(enum_const.signature, signature);
        assert_eq!(enum_const.signature, class_const.signature);
        assert_eq!(enum_const.start_line, line);
        assert_eq!(
            &src[enum_const.source_start_byte..enum_const.source_end_byte],
            signature.as_bytes()
        );
    }
    for invalid in [
        &b"<?php\nenum E {\n    const string A;\n}\n"[..],
        b"<?php\nenum E {\n    const A = ;\n}\n",
    ] {
        let p = parse("T.php", "PHP", invalid);
        assert_eq!(p.failures[0].code, "E_PARSE_ERROR", "{p:?}");
    }
    // An empty string is a value.
    let p = parse(
        "S.php",
        "PHP",
        b"<?php\nenum E {\n    const A = '', B = \"\";\n}\n",
    );
    assert!(p.failures.is_empty(), "{p:?}");
    assert_eq!(tests::lookup(&p, "variable", "E.A").signature, "A = ''");
    assert_eq!(tests::lookup(&p, "variable", "E.B").signature, "B = \"\"");
    let masked = super::mask::php(b"<?php\nenum E {\n    #[A([1])] public const X = [1, 2];\n}\n");
    assert_eq!(
        masked,
        b"<?php\nenum E {\n    #[A([1])] case         X         ;\n}\n"
    );
}

#[test]
fn php_attributed_enum_case_stays_a_case() {
    // A case node starts at its attributes; only its keyword tells a real
    // case from a masked constant.
    let src = b"<?php\nenum E {\n    #[Deprecated] case Old;\n    #[A] #[B(1)]\n    case New;\n    #[A] const X = 1;\n    public function f() {}\n}\n";
    let p = parse("E.php", "PHP", src);
    assert!(p.failures.is_empty(), "{p:?}");
    assert_eq!(tests::lookup(&p, "field", "E.Old").signature, "Old");
    assert_eq!(tests::lookup(&p, "field", "E.New").start_line, 4);
    assert_eq!(tests::lookup(&p, "variable", "E.X").signature, "X = 1");
    tests::lookup(&p, "method", "E.f");
    assert!(
        !p.entities
            .iter()
            .any(|e| e.kind == "variable" && e.name != "E.X"),
        "{p:?}"
    );
}

#[test]
fn enum_and_annotation_masks_scan_unclosed_input_once() {
    // Each enum used to rescan to the end of the file, and each annotation
    // to the end of its unclosed argument list: quadratic in these inputs.
    let started = std::time::Instant::now();
    let php = [&b"<?php\n"[..], &b"enum a{".repeat(200_000)].concat();
    assert_eq!(super::mask::php(&php), php);
    let kotlin = b"@a(".repeat(300_000);
    assert!(super::mask::kotlin_runs(&kotlin).is_empty());
    let kotlin = [b"@a<".repeat(300_000), b"class X".to_vec()].concat();
    assert!(super::mask::kotlin_runs(&kotlin).is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn php_enum_constants_keep_names_and_lines_around_comments_and_breaks() {
    let src = b"<?php\nenum E {\n    const A = 1, /* why */ B = 2 /* end */;\n    public\n    const C = 3, # x, y\n        G = '#, //';\n    case D;\n    public function f() {}\n}\n";
    let masked = super::mask::php(src);
    assert_eq!(
        masked.iter().filter(|&&b| b == b'\n').count(),
        src.iter().filter(|&&b| b == b'\n').count()
    );
    let p = parse("E.php", "PHP", src);
    assert!(p.failures.is_empty(), "{p:?}");
    for (name, signature, line) in [
        ("A", "A = 1", 3),
        ("B", "B = 2", 3),
        ("C", "C = 3", 5),
        ("G", "G = '#, //'", 6),
    ] {
        let c = tests::lookup(&p, "variable", &format!("E.{name}"));
        assert_eq!((c.signature.as_str(), c.start_line), (signature, line));
    }
    assert_eq!(tests::lookup(&p, "field", "E.D").start_line, 7);
    assert_eq!(tests::lookup(&p, "method", "E.f").start_line, 8);
    assert!(!p.entities.iter().any(|e| e.name.ends_with('.')), "{p:?}");
}

#[test]
fn php_enum_text_inside_strings_and_heredocs_is_not_rewritten() {
    // PHP strings, heredocs and nowdocs span lines.
    let src = b"<?php\n$s = \"enum E {\nconst A = 1\";\n$h = <<<EOT\nenum H {\n    const B = 2;\nEOT;\n$n = <<<'NOW'\n  enum N { const C = 3;\n  NOW;\nfunction after(): int { return 1; }\nenum Real {\n    const D = 4;\n    public function f() {}\n}\n";
    let masked = super::mask::php(src);
    let real = src.windows(4).position(|w| w == b"Real").unwrap();
    assert_eq!(masked[..real], src[..real]);
    let p = parse("S.php", "PHP", src);
    assert!(p.failures.is_empty(), "{p:?}");
    tests::lookup(&p, "function", "after");
    assert_eq!(tests::lookup(&p, "variable", "Real.D").signature, "D = 4");
    tests::lookup(&p, "method", "Real.f");
    // An unterminated heredoc ends the scan instead of repeating it.
    let started = std::time::Instant::now();
    let open = [&b"<?php\n"[..], &b"<<<A\n".repeat(200_000)].concat();
    assert_eq!(super::mask::php(&open), open);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn php_heredoc_header_at_end_of_file_does_not_panic() {
    for src in [
        &b"<?php $s = <<<'EOT"[..],
        b"<?php $s = <<<\"EOT",
        b"<?php $s = <<<EOT",
        b"<?php $s = <<<'",
        b"<?php $s = <<<",
    ] {
        assert_eq!(super::mask::php(src), src);
        parse("H.php", "PHP", src);
    }
}

#[test]
fn php_enum_mask_stays_inside_php_code() {
    // Inline HTML is no code: its enum-like text and its quotes are inert,
    // and a rewrite never reaches across a close tag.
    for src in [
        &b"<p>enum E { const A = <?php echo 1; function f() {} ?>\n"[..],
        b"<p>don't</p><?php\nfunction f() {}\n?>enum E { const A = 1; }\n",
        b"<?php\nenum E {\n    const A = 1 ?><b>x</b><?php ;\n}\n",
        b"<?php // enum E { const A = 1; ?> enum F { const B = 2; }\n",
    ] {
        assert_eq!(
            super::mask::php(src),
            src,
            "{}",
            String::from_utf8_lossy(src)
        );
    }
    let src = b"<p>don't</p><?php\nenum R {\n    const A = 1;\n    public function g() {}\n}\n?><i>it's</i>\n";
    let p = parse("T.php", "PHP", src);
    assert!(p.failures.is_empty(), "{p:?}");
    tests::lookup(&p, "variable", "R.A");
    tests::lookup(&p, "method", "R.g");
    let p = parse(
        "F.php",
        "PHP",
        b"<p>enum E { const A = <?php echo 1; function f() {} ?>\n",
    );
    tests::lookup(&p, "function", "f");
}

#[test]
fn php_enum_constant_with_invalid_utf8_name_does_not_panic() {
    // The published name is decoded lossily, so it is longer than the raw
    // bytes; the span lookup must not slice by the raw length.
    let src = b"<?php\nenum E {\n    const A = 1, b\xe9 = 2;\n    public function g() {}\n}\n";
    let p = parse("L.php", "PHP", src);
    assert!(p.failures.is_empty(), "{p:?}");
    tests::lookup(&p, "method", "E.g");
    let latin = tests::lookup(&p, "variable", "E.b\u{fffd}");
    assert_eq!(latin.start_line, 3);
    assert_eq!(
        &src[latin.source_start_byte..latin.source_end_byte],
        b"b\xe9 = 2"
    );
}

#[test]
fn php_enum_mask_skips_interpolated_strings_and_string_close_tags() {
    // Quotes inside `{$...}` or `${...}` belong to the interpolation, not
    // to the end of the string.
    for src in [
        &b"<?php $s = \"{$x[\"enum E { const A = 1\"]}\"; function f() {}\n"[..],
        b"<?php $s = \"${x['enum E { const A = 1']}\"; function f() {}\n",
        b"<?php $s = `{$x[\"enum E { const A = 1\"]}`; function f() {}\n",
    ] {
        assert_eq!(
            super::mask::php(src),
            src,
            "{}",
            String::from_utf8_lossy(src)
        );
        let p = parse("I.php", "PHP", src);
        assert!(p.failures.is_empty(), "{p:?}");
        tests::lookup(&p, "function", "f");
    }
    // A close tag inside a string value closes nothing.
    let src = b"<?php\nenum E {\n    const URL = 'a?>b';\n    public function f() {}\n}\n";
    let p = parse("U.php", "PHP", src);
    assert!(p.failures.is_empty(), "{p:?}");
    assert_eq!(
        tests::lookup(&p, "variable", "E.URL").signature,
        "URL = 'a?>b'"
    );
    tests::lookup(&p, "method", "E.f");
    // Deep interpolation nesting is no recursion.
    let deep = [&b"<?php $s = "[..], &b"\"{$a[".repeat(100_000)].concat();
    assert_eq!(super::mask::php(&deep), deep);
}

#[test]
fn php_enum_constant_elements_cost_linear_time() {
    // Each element used to re-hash and re-split the whole statement.
    let elements: Vec<String> = (0..60_000).map(|i| format!("A{i}=1")).collect();
    let src = format!("<?php\nenum E {{\n    const {};\n}}\n", elements.join(","));
    let started = std::time::Instant::now();
    let p = parse("M.php", "PHP", src.as_bytes());
    assert!(p.failures.is_empty());
    assert_eq!(p.entities.len(), 60_001);
    assert_eq!(
        tests::lookup(&p, "variable", "E.A59999").signature,
        "A59999=1"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
}

#[test]
fn php_typed_enum_constants_parse_like_typed_class_constants() {
    let body = "    const string TYPED = 'x';\n    public const ?int N = null;\n    final public const int|string U = 1;\n    public final const \\Foo\\Bar&Baz I = X;\n    protected const (A&B)|null D = null;\n    const Status DEFAULT = Status::On, OTHER = Status::Off;\n";
    let src = format!(
        "<?php\nenum E {{\n    case On;\n{body}    public function m() {{}}\n}}\nclass K {{\n{body}}}\n"
    );
    let p = parse("T.php", "PHP", src.as_bytes());
    assert!(p.failures.is_empty(), "{p:?}");
    tests::lookup(&p, "field", "E.On");
    tests::lookup(&p, "method", "E.m");
    for (name, signature, line) in [
        ("TYPED", "TYPED = 'x'", 4),
        ("N", "N = null", 5),
        ("U", "U = 1", 6),
        ("I", "I = X", 7),
        ("D", "D = null", 8),
        ("DEFAULT", "DEFAULT = Status::On", 9),
        ("OTHER", "OTHER = Status::Off", 9),
    ] {
        let in_enum = tests::lookup(&p, "variable", &format!("E.{name}"));
        // Control: the grammar already parses typed class constants; the
        // mask leaves the class alone and both publish the same signature.
        let in_class = tests::lookup(&p, "variable", &format!("K.{name}"));
        assert_eq!(in_enum.signature, signature);
        assert_eq!(in_class.signature, signature);
        assert_eq!(in_enum.start_line, line);
    }
    let class = b"<?php\nclass K {\n    const string TYPED = 'x';\n    final public const ?int N = null;\n}\n";
    assert_eq!(super::mask::php(class), class);
    // A typed constant without a value, or with a malformed head, keeps
    // its parse error.
    for invalid in [
        &b"<?php\nenum E {\n    const string A;\n    public function m() {}\n}\n"[..],
        b"<?php\nenum E {\n    const int A = ;\n    public function m() {}\n}\n",
        b"<?php\nenum E {\n    const string A B = 1;\n    public function m() {}\n}\n",
    ] {
        assert_eq!(super::mask::php(invalid), invalid);
        let p = parse("N.php", "PHP", invalid);
        assert_eq!(p.failures[0].code, "E_PARSE_ERROR", "{p:?}");
    }
}

#[test]
fn php_other_enum_body_members_keep_their_declarations() {
    for (src, wanted) in [
        (
            &b"<?php\nenum A: string implements HasLabel {\n    use Greets;\n    case X = 'x';\n    public static function make(): self { return self::X; }\n    public function m() {}\n}\n"[..],
            &["field A.X", "method A.make", "method A.m"][..],
        ),
        (
            b"<?php\nenum B {\n    const ONE = 1;\n    case First;\n    public function m() {}\n}\n",
            &["variable B.ONE", "field B.First", "method B.m"],
        ),
        (
            b"<?php\nenum D {\n    #[Deprecated]\n    const OLD = 1;\n    case X;\n    public function m() {}\n}\n",
            &["variable D.OLD", "field D.X", "method D.m"],
        ),
        (
            b"<?php\ninterface HasLabel { const LABEL = 'l'; public function label(): string; }\nenum E implements HasLabel {\n    case X;\n    public function label(): string { return self::LABEL; }\n}\n",
            &["variable HasLabel.LABEL", "field E.X", "method E.label"],
        ),
        (
            b"<?php\nenum G {\n    case X;\n    public function __invoke() {}\n    abstract public function a();\n    final public function f() {}\n}\n",
            &["field G.X", "method G.__invoke", "method G.a", "method G.f"],
        ),
    ] {
        let p = parse("F.php", "PHP", src);
        assert!(p.failures.is_empty(), "{p:?}");
        for want in wanted {
            let (kind, name) = want.split_once(' ').unwrap();
            tests::lookup(&p, kind, name);
        }
        assert!(!p.entities.iter().any(|e| e.kind == "function"), "{p:?}");
    }
}
