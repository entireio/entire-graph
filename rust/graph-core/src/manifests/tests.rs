use super::*;
use std::collections::BTreeSet;

fn deps(path: &str, src: &str) -> Vec<String> {
    parse(path, src.as_bytes())
        .unwrap_or_default()
        .dependencies
        .iter()
        .map(|d| format!("{}-{} {}", d.start_line, d.end_line, d.signature()))
        .collect()
}

#[test]
fn package_json_declares_each_section_with_its_line() {
    let src = "\u{feff}{\n  \"name\": \"web\",\n  \"dependencies\": {\n    \"react\": \"^18.2.0\",\n    \"@scope/pkg\": \"npm:other@1\"\n  },\n  \"devDependencies\": {\"jest\": \"29\"},\n  \"peerDependencies\": {\"react-dom\": \">=18\"},\n  \"optionalDependencies\": {\"fsevents\": \"*\"},\n  \"bundledDependencies\": [\"react\"],\n  \"engines\": {\"node\": \">=18\"}\n}\n";
    assert_eq!(
        deps("web/package.json", src),
        [
            "4-4 dependencies: react ^18.2.0",
            "5-5 dependencies: @scope/pkg npm:other@1",
            "7-7 devDependencies: jest 29",
            "8-8 peerDependencies: react-dom >=18",
            "9-9 optionalDependencies: fsevents *",
        ]
    );
}

#[test]
fn rejected_manifests_are_errors_and_other_files_are_not() {
    for (path, src) in [
        ("package.json", "{\"dependencies\": "),
        ("Cargo.toml", "[dependencies\n"),
        ("pyproject.toml", "x = = 1"),
        ("pom.xml", "<project><dependencies>"),
        ("go.mod", "require (\n"),
    ] {
        assert!(parse(path, src.as_bytes()).is_err(), "{path}");
    }
    assert!(parse("package.json", b"\xff\xfe").is_err());
    // Not a manifest: nothing to reject.
    assert!(parse("tsconfig.json", b"{")
        .unwrap()
        .dependencies
        .is_empty());
}

#[test]
fn a_rejected_manifest_is_a_partial_failure() {
    let files = [
        ("package.json".to_owned(), "{\"dependencies\": {".to_owned()),
        (
            "web/package.json".to_owned(),
            "{\"dependencies\": {\"a\": \"1\"}}".to_owned(),
        ),
    ];
    let mut inv = crate::inventory::fixture_files(&files);
    crate::populate(&mut inv);
    let failures: Vec<_> = inv
        .failures
        .iter()
        .map(|d| format!("{} {} {}", d.code, d.file_path, d.detail))
        .collect();
    assert_eq!(
        failures,
        ["E_PARSE_ERROR package.json package.json is not valid JSON"]
    );
}

#[test]
fn a_version_change_keeps_the_ids_of_names_declared_twice() {
    let ids = |version: &str| -> Vec<String> {
        let src = format!(
            "{{\n\"dependencies\": {{\"react\": \"{version}\"}},\n\"peerDependencies\": {{\"react\": \">=18\"}}\n}}"
        );
        let files = [("package.json".to_owned(), src)];
        let mut inv = crate::inventory::fixture_files(&files);
        crate::populate(&mut inv);
        inv.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == KIND)
            .map(|s| s.id.clone())
            .collect()
    };
    let before = ids("^18.2.0");
    assert_eq!(before.len(), 2);
    assert_ne!(before[0], before[1]);
    assert_eq!(before, ids("^19.0.0"));
}

#[test]
fn package_json_rejects_what_npm_does_not_accept() {
    // Not JSON at all, a section that is not an object, a non-string range.
    assert!(deps("package.json", "{\"dependencies\": {\"a\": \"1\"").is_empty());
    assert!(deps("package.json", "{\"dependencies\": [\"a\"]}").is_empty());
    assert_eq!(
        deps(
            "package.json",
            "{\"dependencies\": {\"a\": 1, \"b\": \"2\"}}"
        ),
        ["1-1 dependencies: b 2"]
    );
    // Only manifests by their exact file name.
    assert!(deps("package.json5", "{\"dependencies\": {\"a\": \"1\"}}").is_empty());
    assert!(deps("tsconfig.json", "{\"dependencies\": {\"a\": \"1\"}}").is_empty());
}

#[test]
fn cargo_reads_renamed_inherited_target_and_workspace_dependencies() {
    let src = r#"[package]
name = "app"

[dependencies]
serde.workspace = true
json = { package = "serde_json", version = "1" }
core = { workspace = true, features = ["x"] }
local = { path = "../local" }
pinned = { git = "https://example.invalid/pinned.git", tag = "v1" }
plain = "0.3"
not-a-spec = 3

[dependencies.tokio]
version = "1.36"
features = ["full"]

[dev-dependencies]
tempfile = "3"

[target.'cfg(unix)'.dependencies]
libc = "0.2"

[workspace.dependencies]
anyhow = "1.0"
"#;
    assert_eq!(
        deps("crates/app/Cargo.toml", src),
        [
            "5-5 dependencies: serde workspace",
            "6-6 dependencies: json (package serde_json) 1",
            "7-7 dependencies: core workspace",
            "8-8 dependencies: local path ../local",
            "9-9 dependencies: pinned git https://example.invalid/pinned.git tag v1",
            "10-10 dependencies: plain 0.3",
            "13-13 dependencies: tokio 1.36",
            "18-18 dev-dependencies: tempfile 3",
            "21-21 target.cfg(unix).dependencies: libc 0.2",
            "24-24 workspace.dependencies: anyhow 1.0",
        ]
    );
    let manifest = parse("Cargo.toml", src.as_bytes()).unwrap();
    let templates: Vec<_> = manifest
        .dependencies
        .iter()
        .filter(|d| d.template)
        .map(|d| d.name.as_str())
        .collect();
    assert_eq!(templates, ["anyhow"]);
    // Invalid TOML yields nothing rather than a guess.
    assert!(deps("Cargo.toml", "[dependencies]\nserde = \n").is_empty());
}

#[test]
fn pyproject_reads_pep508_and_poetry_declarations() {
    let src = r#"[project]
name = "pkg"
dependencies = [
  "requests[socks]>=2.31",
  "typing_extensions; python_version < '3.11'",
  "Zope.Interface",
  "pkg @ https://example.invalid/pkg.whl",
  "not a requirement!",
]

[project.optional-dependencies]
test = ["pytest>=7"]

[dependency-groups]
dev = ["ruff", {include-group = "test"}]

[tool.poetry.dependencies]
python = "^3.11"
httpx = "^0.27"
local = { path = "../local" }

[tool.poetry.group.docs.dependencies]
mkdocs = { version = "^1.5" }
"#;
    assert_eq!(
        deps("py/pyproject.toml", src),
        [
            "4-4 project.dependencies: requests >=2.31",
            "5-5 project.dependencies: typing_extensions ; python_version < '3.11'",
            "6-6 project.dependencies: Zope.Interface",
            "7-7 project.dependencies: pkg @ https://example.invalid/pkg.whl",
            "8-8 project.dependencies: not a requirement!",
            "12-12 project.optional-dependencies.test: pytest >=7",
            "15-15 dependency-groups.dev: ruff",
            "19-19 tool.poetry.dependencies: httpx ^0.27",
            "20-20 tool.poetry.dependencies: local path ../local",
            "23-23 tool.poetry.group.docs.dependencies: mkdocs ^1.5",
        ]
    );
    assert_eq!(pep508("  -x"), None);
    assert_eq!(pep508("a[b"), None);
    assert_eq!(python_name("Typing__Extensions"), "typing_extensions");
    assert_eq!(python_name("zope.interface"), python_name("Zope-Interface"));
}

// quick-xml reports each reference as its own event. One it cannot resolve,
// such as an HTML entity in a description, rejects the pom only where a read
// path holds it; a resolvable one inside a value reads as before.
#[test]
fn pom_unresolved_entities_reject_only_read_values() {
    let unread = r#"<project>
  <name>Caf&eacute; &copy; 2026</name>
  <description>&nbsp;Docs</description>
  <dependencies>
    <dependency><groupId>a&#38;b</groupId><artifactId>x&lt;y</artifactId></dependency>
  </dependencies>
</project>
"#;
    assert_eq!(deps("u/pom.xml", unread), ["5-5 dependencies: a&b:x<y"]);
    let read = r#"<project>
  <dependencies>
    <dependency><groupId>g</groupId><artifactId>a</artifactId><version>&nbsp;1</version></dependency>
  </dependencies>
</project>
"#;
    assert!(deps("r/pom.xml", read).is_empty());
}

#[test]
fn pom_reads_direct_dependencies_only() {
    let src = r#"<?xml version="1.0"?>
<project>
  <parent><groupId>com.example</groupId><artifactId>parent</artifactId></parent>
  <dependencyManagement><dependencies><dependency>
    <groupId>managed</groupId><artifactId>managed</artifactId><version>1</version>
  </dependency></dependencies></dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter-api</artifactId>
      <version>${junit.version}</version>
      <scope>test</scope>
      <exclusions><exclusion><groupId>x</groupId><artifactId>excluded</artifactId></exclusion></exclusions>
    </dependency>
    <dependency><groupId>a&amp;b</groupId><artifactId>amp</artifactId></dependency>
  </dependencies>
  <build><plugins><plugin><dependencies><dependency>
    <groupId>plugin</groupId><artifactId>plugin-dep</artifactId>
  </dependency></dependencies></plugin></plugins></build>
  <profiles><profile><dependencies><dependency>
    <groupId>p</groupId><artifactId>profiled</artifactId><version>2</version>
  </dependency></dependencies></profile></profiles>
</project>
"#;
    assert_eq!(
        deps("jv/pom.xml", src),
        [
            "8-14 dependencies: org.junit.jupiter:junit-jupiter-api ${junit.version} (test)",
            "15-15 dependencies: a&b:amp",
            "20-22 profiles.dependencies: p:profiled 2",
        ]
    );
    let parent = |src: &str| parse("pom.xml", src.as_bytes()).unwrap().parent;
    assert_eq!(parent(src).as_deref(), Some("../pom.xml"));
    assert_eq!(parent("<project><dependencies/></project>"), None);
    assert_eq!(
        parent("<project><parent><relativePath>../base/pom.xml</relativePath></parent></project>")
            .as_deref(),
        Some("../base/pom.xml")
    );
    assert_eq!(
        parent("<project><parent><relativePath/></parent></project>").as_deref(),
        Some("")
    );
    // A document type may declare entities; an unbalanced document is not XML.
    assert!(deps(
        "pom.xml",
        "<!DOCTYPE project [<!ENTITY a \"b\">]><project><dependencies><dependency><artifactId>&a;</artifactId></dependency></dependencies></project>"
    )
    .is_empty());
    assert!(deps(
        "pom.xml",
        "<project><dependencies><dependency><artifactId>x</artifactId></dependency></dependencies>"
    )
    .is_empty());
}

#[test]
fn go_mod_reads_require_lines_and_blocks() {
    let src = "module example.org/svc // the service\n\ngo 1.22\n\nrequire (\n\tgithub.com/pkg/errors v0.9.1\n\t// a comment line\n\tgolang.org/x/sync v0.7.0 // indirect\n\t\"example.org/quoted\" `v1.0.0`\n)\n\nrequire github.com/stretchr/testify v1.9.0 // indirect; test only\n\nreplace (\n\tgithub.com/pkg/errors => ../errors\n)\nexclude example.org/bad v1.0.0\n";
    assert_eq!(
        deps("gosvc/go.mod", src),
        [
            "6-6 require: github.com/pkg/errors v0.9.1",
            "8-8 require: golang.org/x/sync v0.7.0 (indirect)",
            "9-9 require: example.org/quoted v1.0.0",
            "12-12 require: github.com/stretchr/testify v1.9.0 (indirect)",
        ]
    );
    assert_eq!(
        deps(
            "go.mod",
            "module m\nrequire ( example.com/foo v1.2.3 )\nreplace ( a => ../a )\n"
        ),
        ["2-2 require: example.com/foo v1.2.3"]
    );
    // An unterminated block or string is not a go.mod.
    assert!(deps("go.mod", "module m\nrequire (\n\ta v1\n").is_empty());
    assert!(deps("go.mod", "module m\nrequire \"a v1\n").is_empty());
}

#[test]
fn credential_shaped_constraints_are_redacted() {
    let url = format!(
        "git+{}://{}:{}@{}/repo.git",
        "https", "user", "pw", "example.invalid"
    );
    let src = format!("{{\"dependencies\": {{\"private\": \"{url}\"}}}}");
    let signature = &deps("package.json", &src)[0];
    assert_eq!(signature, "1-1 dependencies: private <redacted>");
    // An npm alias names a package; one that hides a credential does not.
    assert_eq!(
        deps(
            "package.json",
            "{\"dependencies\": {\"a\": \"npm:@scope/b@1\"}}"
        ),
        ["1-1 dependencies: a npm:@scope/b@1"]
    );
    let src = format!("{{\"dependencies\": {{\"a\": \"npm:{}\"}}}}", url);
    assert_eq!(
        deps("package.json", &src),
        ["1-1 dependencies: a <redacted>"]
    );
    // A URL without a password is shown.
    let src = "{\"dependencies\": {\"public\": \"git+https://example.invalid/repo.git\"}}";
    assert_eq!(
        deps("package.json", src),
        ["1-1 dependencies: public git+https://example.invalid/repo.git"]
    );
}

#[test]
fn package_names_follow_each_ecosystem() {
    assert_eq!(
        package_of(Ecosystem::Npm, "@scope/pkg/sub/file.js"),
        Some("@scope/pkg")
    );
    assert_eq!(package_of(Ecosystem::Npm, "lodash/fp"), Some("lodash"));
    for local in [
        "./x",
        "../x",
        "/abs",
        "#internal",
        "node:fs",
        "https://example.invalid/x.js",
        "@scope",
    ] {
        assert_eq!(package_of(Ecosystem::Npm, local), None, "{local}");
    }
    assert_eq!(
        package_of(Ecosystem::Cargo, "::serde::Serialize"),
        Some("serde")
    );
    assert_eq!(package_of(Ecosystem::Cargo, "crate::x"), None);
    assert_eq!(package_of(Ecosystem::Python, "httpx.Client"), Some("httpx"));
    assert_eq!(package_of(Ecosystem::Python, ".sibling"), None);
    assert!(segment_prefix(
        "golang.org/x/sync/errgroup",
        "golang.org/x/sync",
        '/'
    ));
    assert!(!segment_prefix(
        "golang.org/x/synchronous",
        "golang.org/x/sync",
        '/'
    ));
}

// ------------------------------------------------------------ whole pipeline

fn graph(files: &[(&str, &str)], full: bool) -> (Vec<String>, BTreeSet<String>) {
    let files: Vec<_> = files
        .iter()
        .map(|(p, c)| ((*p).to_owned(), (*c).to_owned()))
        .collect();
    let mut inv = crate::inventory::fixture_files(&files);
    inv.full = full;
    crate::populate(&mut inv);
    let records = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .filter(|s| s.kind == KIND)
        .map(|s| format!("{} {}:{}", s.id, s.file_path, s.start_line))
        .collect();
    let mut links = BTreeSet::new();
    crate::resolve_base_relations(&mut inv, |r: Relation| {
        if r.kind == "IMPORTS" && r.to_id.contains(":dependency:") {
            let manifest = r
                .evidence
                .iter()
                .find(|e| e.kind == "manifest_dependency")
                .unwrap();
            assert_eq!(r.resolution, "import_resolved");
            assert_eq!(r.target_kind, "symbol");
            links.insert(format!(
                "{} -> {} ({}:{})",
                r.from_id.trim_start_matches("fixture:file:"),
                r.to_id.trim_start_matches("fixture:"),
                manifest.file_path,
                manifest.start_line
            ));
        }
    });
    (records, links)
}

fn five_ecosystems() -> Vec<(&'static str, &'static str)> {
    vec![
        ("package.json", "{\"name\":\"root\",\"workspaces\":[\"web\",\"packages/*\"],\n\"devDependencies\":{\"typescript\":\"5\"}}"),
        ("web/package.json", "{\n\"name\": \"web\",\n\"dependencies\": {\n\"react\": \"^18.2.0\",\n\"@acme/ui\": \"workspace:*\"\n}\n}"),
        ("web/src/app.js", "import React from \"react\";\nimport { Button } from \"@acme/ui\";\nimport fs from \"fs\";\nimport ts from \"typescript\";\nimport left from \"left-pad\";\nexport function App() { return React.createElement(Button); }\n"),
        ("web/src/other.ts", "import { useState } from \"react\";\nexport const x = useState;\n"),
        ("packages/ui/package.json", "{\"name\":\"@acme/ui\",\"main\":\"src/index.js\"}"),
        ("packages/ui/src/index.js", "export function Button() { return null; }\n"),
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.dependencies]\nserde = \"1.0\"\nanyhow = \"1\"\n"),
        ("crates/app/Cargo.toml", "[package]\nname = \"app\"\n\n[dependencies]\nserde.workspace = true\njson = { package = \"serde_json\", version = \"1\" }\nmy-core = { path = \"../core\", package = \"core\" }\n"),
        ("crates/app/src/main.rs", "use serde::Serialize;\nuse json::Value;\nuse my_core::helper;\nuse anyhow::Result;\nuse std::fmt;\nfn main() { helper(); }\n"),
        ("crates/core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("crates/core/src/lib.rs", "pub fn helper() {}\n"),
        ("py/pyproject.toml", "[project]\nname = \"pkg\"\ndependencies = [\n  \"requests>=2.31\",\n  \"PyYAML==6.0\",\n  \"typing-extensions\",\n]\n"),
        ("py/src/pkg/main.py", "import requests\nimport yaml\nfrom typing_extensions import Self\nimport os\n"),
        ("jv/pom.xml", "<project>\n<dependencies>\n<dependency>\n<groupId>org.apache.commons</groupId>\n<artifactId>commons-lang3</artifactId>\n<version>3.12.0</version>\n</dependency>\n<dependency>\n<groupId>com.fasterxml.jackson.core</groupId>\n<artifactId>jackson-databind</artifactId>\n</dependency>\n</dependencies>\n</project>\n"),
        ("jv/src/main/java/com/example/App.java", "package com.example;\nimport org.apache.commons.lang3.StringUtils;\nimport com.fasterxml.jackson.databind.ObjectMapper;\nimport java.util.List;\npublic class App {}\n"),
        ("gosvc/go.mod", "module example.org/svc\n\ngo 1.22\n\nrequire (\n\tgithub.com/pkg/errors v0.9.1\n\tgolang.org/x/sync v0.7.0 // indirect\n)\n"),
        ("gosvc/cmd/main.go", "package main\n\nimport (\n\t\"fmt\"\n\t\"github.com/pkg/errors\"\n\t\"golang.org/x/sync/errgroup\"\n\t\"golang.org/x/synchronous\"\n)\n\nfunc main() { fmt.Println(errors.New(\"x\")); var g errgroup.Group; _ = g }\n"),
    ]
}

#[test]
fn imports_link_to_the_declaring_dependency_in_five_ecosystems() {
    let wanted: BTreeSet<String> = [
        // npm: a nested manifest, a workspace member, and a root manifest
        // that declares the package for the whole workspace.
        "web/src/app.js -> JSON:web/package.json:dependency:react (web/package.json:4)",
        "web/src/app.js -> JSON:web/package.json:dependency:@acme/ui (web/package.json:5)",
        "web/src/app.js -> JSON:package.json:dependency:typescript (package.json:2)",
        "web/src/other.ts -> JSON:web/package.json:dependency:react (web/package.json:4)",
        // Cargo: inherited, renamed by key, and renamed to a local crate.
        "crates/app/src/main.rs -> TOML:crates/app/Cargo.toml:dependency:serde (crates/app/Cargo.toml:5)",
        "crates/app/src/main.rs -> TOML:crates/app/Cargo.toml:dependency:json (crates/app/Cargo.toml:6)",
        "crates/app/src/main.rs -> TOML:crates/app/Cargo.toml:dependency:my-core (crates/app/Cargo.toml:7)",
        // Python: names compared after normalization.
        "py/src/pkg/main.py -> TOML:py/pyproject.toml:dependency:requests (py/pyproject.toml:4)",
        "py/src/pkg/main.py -> TOML:py/pyproject.toml:dependency:typing-extensions (py/pyproject.toml:6)",
        // Maven: the groupId prefixes the imported package.
        "jv/src/main/java/com/example/App.java -> XML:jv/pom.xml:dependency:commons-lang3 (jv/pom.xml:3)",
        // Go: the longest module path that prefixes the import.
        "gosvc/cmd/main.go -> Go Module:gosvc/go.mod:dependency:github.com/pkg/errors (gosvc/go.mod:6)",
        "gosvc/cmd/main.go -> Go Module:gosvc/go.mod:dependency:golang.org/x/sync (gosvc/go.mod:7)",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    for full in [true, false] {
        let (records, links) = graph(&five_ecosystems(), full);
        assert_eq!(links, wanted, "full={full}");
        // Every declared dependency has a record, linked or not.
        assert_eq!(records.len(), 15, "{records:#?}");
    }
}

#[test]
fn undeclared_or_undeterminable_imports_get_no_link() {
    let (_, links) = graph(&five_ecosystems(), true);
    for absent in [
        // Undeclared anywhere, or a standard library.
        "left-pad",
        "dependency:fs",
        "dependency:std",
        "dependency:os",
        "java.util",
        // A workspace template is not importable by itself.
        "Cargo.toml:dependency:anyhow",
        // PyYAML installs `yaml`; nothing in the manifest says so.
        "PyYAML",
        // The groupId does not prefix `com.fasterxml.jackson.databind`.
        "jackson-databind",
        // `golang.org/x/synchronous` is not inside `golang.org/x/sync`.
        "synchronous",
    ] {
        assert!(
            !links.iter().any(|l| l.contains(absent)),
            "{absent}: {links:#?}"
        );
    }
}

#[test]
fn the_nearest_manifest_decides_where_inheritance_stops() {
    // A crate, a Python project and a Go module declare their own
    // dependencies: an enclosing manifest's declaration does not apply.
    let files = [
        ("Cargo.toml", "[package]\nname = \"root\"\n[dependencies]\nserde = \"1\"\n"),
        ("inner/Cargo.toml", "[package]\nname = \"inner\"\n"),
        ("inner/src/lib.rs", "use serde::Serialize;\n"),
        ("pyproject.toml", "[project]\nname = \"a\"\ndependencies = [\"requests\"]\n"),
        ("sub/pyproject.toml", "[project]\nname = \"b\"\n"),
        ("sub/b.py", "import requests\n"),
        ("go.mod", "module example.org/a\nrequire github.com/pkg/errors v0.9.1\n"),
        ("tool/go.mod", "module example.org/tool\n"),
        ("tool/main.go", "package main\nimport \"github.com/pkg/errors\"\nvar _ = errors.New\n"),
        // A Maven module without a <parent> does not inherit; one with does.
        ("pom.xml", "<project><dependencies><dependency><groupId>org.apache.commons</groupId><artifactId>commons-lang3</artifactId></dependency></dependencies></project>"),
        ("orphan/pom.xml", "<project><artifactId>orphan</artifactId></project>"),
        ("orphan/src/A.java", "import org.apache.commons.lang3.StringUtils;\nclass A {}\n"),
        ("child/pom.xml", "<project><parent><artifactId>root</artifactId></parent></project>"),
        ("child/src/B.java", "import org.apache.commons.lang3.StringUtils;\nclass B {}\n"),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> =
        ["child/src/B.java -> XML:pom.xml:dependency:commons-lang3 (pom.xml:1)".to_owned()].into();
    assert_eq!(links, wanted);
}

#[test]
fn ambiguous_maven_groups_need_the_artifact_to_decide() {
    let pom = "<project><dependencies>\
<dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-web</artifactId></dependency>\
<dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-autoconfigure</artifactId></dependency>\
</dependencies></project>";
    let files = [
        ("pom.xml", pom),
        (
            "src/A.java",
            "import org.springframework.boot.autoconfigure.SpringBootApplication;\nclass A {}\n",
        ),
        (
            "src/B.java",
            "import org.springframework.boot.SpringApplication;\nclass B {}\n",
        ),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> =
        ["src/A.java -> XML:pom.xml:dependency:spring-boot-autoconfigure (pom.xml:1)".to_owned()]
            .into();
    assert_eq!(links, wanted);
}

#[test]
fn dependency_records_leave_other_manifest_records_unchanged() {
    // The generic section and setting records of a manifest keep their IDs
    // and containers beside the dependency records.
    let files = [(
        "Cargo.toml",
        "[package]\nname = \"a\"\n[dependencies]\nserde.workspace = true\njson = \"1\"\n",
    )];
    let files: Vec<_> = files
        .iter()
        .map(|(p, c)| ((*p).to_owned(), (*c).to_owned()))
        .collect();
    let mut inv = crate::inventory::fixture_files(&files);
    crate::populate(&mut inv);
    let rows: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| format!("{} {} [{}]", s.kind, s.id, s.container_id))
        .collect();
    assert_eq!(
        rows,
        [
            "dependency fixture:TOML:Cargo.toml:dependency:serde []",
            "dependency fixture:TOML:Cargo.toml:dependency:json []",
            "section fixture:TOML:Cargo.toml:section:package []",
            "setting fixture:TOML:Cargo.toml:setting:name []",
            "section fixture:TOML:Cargo.toml:section:dependencies []",
            "setting fixture:TOML:Cargo.toml:setting:serde.workspace []",
            "setting fixture:TOML:Cargo.toml:setting:json []",
        ]
    );
}

#[test]
fn a_maven_module_inherits_from_the_parent_it_names() {
    let commons = "<dependencies><dependency><groupId>org.apache.commons</groupId><artifactId>commons-lang3</artifactId></dependency></dependencies>";
    let aggregator = format!("<project>{commons}</project>");
    let base = format!("<project>{commons}</project>");
    let files = [
        // An aggregator in the enclosing directory that is nobody's parent.
        ("pom.xml", aggregator.as_str()),
        ("base/pom.xml", base.as_str()),
        // Names the sibling base POM as its parent.
        (
            "app/pom.xml",
            "<project><parent><relativePath>../base/pom.xml</relativePath></parent></project>",
        ),
        (
            "app/src/A.java",
            "import org.apache.commons.lang3.StringUtils;\nclass A {}\n",
        ),
        // Names its parent by directory.
        (
            "lib/pom.xml",
            "<project><parent><relativePath>../base</relativePath></parent></project>",
        ),
        (
            "lib/src/L.java",
            "import org.apache.commons.lang3.StringUtils;\nclass L {}\n",
        ),
        // Turns local lookup off: its parent comes from a repository.
        (
            "remote/pom.xml",
            "<project><parent><relativePath/></parent></project>",
        ),
        (
            "remote/src/R.java",
            "import org.apache.commons.lang3.StringUtils;\nclass R {}\n",
        ),
        // A parent path outside the repository is not followed.
        (
            "outside/pom.xml",
            "<project><parent><relativePath>../../pom.xml</relativePath></parent></project>",
        ),
        (
            "outside/src/O.java",
            "import org.apache.commons.lang3.StringUtils;\nclass O {}\n",
        ),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> = [
        "app/src/A.java -> XML:base/pom.xml:dependency:commons-lang3 (base/pom.xml:1)",
        "lib/src/L.java -> XML:base/pom.xml:dependency:commons-lang3 (base/pom.xml:1)",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(links, wanted);
    // Cycles end.
    let cycle = [
        (
            "a/pom.xml",
            "<project><parent><relativePath>../b/pom.xml</relativePath></parent></project>",
        ),
        (
            "b/pom.xml",
            "<project><parent><relativePath>../a/pom.xml</relativePath></parent></project>",
        ),
        (
            "a/src/A.java",
            "import org.apache.commons.lang3.StringUtils;\nclass A {}\n",
        ),
    ];
    assert!(graph(&cycle, true).1.is_empty());
}

#[test]
fn a_workspace_import_of_the_root_package_links_to_its_declaration() {
    let files = [
        (
            "package.json",
            "{\"name\": \"root-lib\", \"exports\": \"./index.js\", \"workspaces\": [\"app\"]}",
        ),
        ("index.js", "export function helper() {}\n"),
        (
            "app/package.json",
            "{\"name\": \"app\", \"dependencies\": {\"root-lib\": \"workspace:*\"}}",
        ),
        (
            "app/main.js",
            "import { helper } from \"root-lib\";\nhelper();\n",
        ),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> = [
        "app/main.js -> JSON:app/package.json:dependency:root-lib (app/package.json:1)".to_owned(),
    ]
    .into();
    assert_eq!(links, wanted);
}

#[test]
fn an_import_of_a_sibling_maven_module_links_to_its_declaration() {
    let files = [
        ("pom.xml", "<project><groupId>com.acme</groupId><artifactId>parent</artifactId></project>"),
        ("lib/pom.xml", "<project><parent><groupId>com.acme</groupId></parent><artifactId>lib</artifactId></project>"),
        ("lib/src/main/java/com/acme/lib/Util.java", "package com.acme.lib;\npublic class Util {}\n"),
        ("tools/pom.xml", "<project><parent><groupId>com.acme</groupId></parent><artifactId>tools</artifactId></project>"),
        ("tools/src/main/java/com/acme/tools/Tool.java", "package com.acme.tools;\npublic class Tool {}\n"),
        (
            "app/pom.xml",
            "<project><parent><groupId>com.acme</groupId></parent><artifactId>app</artifactId>\
<dependencies><dependency><groupId>com.acme</groupId><artifactId>lib</artifactId><version>1</version></dependency></dependencies></project>",
        ),
        // A sibling module it declares, its own class, and a sibling it does not declare.
        (
            "app/src/main/java/com/acme/app/App.java",
            "package com.acme.app;\nimport com.acme.lib.Util;\nimport com.acme.app.Other;\nimport com.acme.tools.Tool;\nclass App {}\n",
        ),
        ("app/src/main/java/com/acme/app/Other.java", "package com.acme.app;\npublic class Other {}\n"),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> = [
        "app/src/main/java/com/acme/app/App.java -> XML:app/pom.xml:dependency:lib (app/pom.xml:1)"
            .to_owned(),
    ]
    .into();
    assert_eq!(links, wanted);
    let coordinates = |src: &str| parse("pom.xml", src.as_bytes()).unwrap().coordinates;
    assert_eq!(
        coordinates("<project><parent><groupId>g</groupId><artifactId>p</artifactId></parent><artifactId>a</artifactId></project>"),
        Some(("g".to_owned(), "a".to_owned()))
    );
    assert_eq!(coordinates("<project><groupId>g</groupId></project>"), None);
}

#[test]
fn a_local_python_path_dependency_links_its_resolved_imports() {
    let files = [
        // Poetry and uv path dependencies on packages of this repository.
        (
            "app/pyproject.toml",
            "[project]\nname = \"app\"\ndependencies = [\"shared\"]\n\n[tool.uv.sources]\nshared = { path = \"../shared\" }\n\n[tool.poetry.dependencies]\ncore = { path = \"../core\" }\n",
        ),
        ("app/app/main.py", "import core\nimport shared.util\nimport helpers\n"),
        ("app/app/__init__.py", ""),
        ("core/pyproject.toml", "[project]\nname = \"core\"\n"),
        ("core/src/core/__init__.py", "def run():\n    pass\n"),
        ("shared/pyproject.toml", "[project]\nname = \"shared\"\n"),
        ("shared/src/shared/__init__.py", ""),
        ("shared/src/shared/util.py", "def help():\n    pass\n"),
        // A local module that no path dependency contains, under a declared
        // name that is not a path dependency.
        ("lib/pyproject.toml", "[project]\nname = \"lib\"\ndependencies = [\"helpers>=1\"]\n"),
        ("lib/use.py", "import helpers\n"),
        ("lib/helpers.py", "def h():\n    pass\n"),
    ];
    let (_, links) = graph(&files, true);
    assert!(
        !links.iter().any(|l| l.starts_with("lib/")),
        "a resolved import outside any path dependency links nothing: {links:#?}"
    );
    for wanted in [
        "app/app/main.py -> TOML:app/pyproject.toml:dependency:core (app/pyproject.toml:9)",
        "app/app/main.py -> TOML:app/pyproject.toml:dependency:shared (app/pyproject.toml:3)",
    ] {
        assert!(links.contains(wanted), "missing {wanted}: {links:#?}");
    }
}

#[test]
fn a_sibling_declared_by_the_project_group_links_too() {
    let files = [
        ("pom.xml", "<project><groupId>com.acme</groupId><artifactId>parent</artifactId></project>"),
        ("lib/pom.xml", "<project><parent><groupId>com.acme</groupId></parent><artifactId>lib</artifactId></project>"),
        ("lib/src/main/java/com/acme/lib/Util.java", "package com.acme.lib;\npublic class Util {}\n"),
        (
            "app/pom.xml",
            "<project><parent><groupId>com.acme</groupId></parent><artifactId>app</artifactId>\
<dependencies><dependency><groupId>${project.groupId}</groupId><artifactId>lib</artifactId></dependency></dependencies></project>",
        ),
        ("app/src/main/java/com/acme/app/App.java", "package com.acme.app;\nimport com.acme.lib.Util;\nclass App {}\n"),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> = [
        "app/src/main/java/com/acme/app/App.java -> XML:app/pom.xml:dependency:lib (app/pom.xml:1)"
            .to_owned(),
    ]
    .into();
    assert_eq!(links, wanted);
}

#[test]
fn a_local_path_dependency_needs_a_manifest_at_its_path() {
    let files = [
        // Cargo: a path that holds the crate, and one that does not exist.
        ("app/Cargo.toml", "[package]\nname = \"app\"\n[dependencies]\ncore = { path = \"../core\" }\ngone = { path = \"../gone\" }\n"),
        ("app/src/main.rs", "use core::helper;\nuse gone::thing;\nfn main() { helper(); }\n"),
        ("core/Cargo.toml", "[package]\nname = \"core\"\n"),
        ("core/src/lib.rs", "pub fn helper() {}\n"),
        // npm: file: to a package, and file: to a directory without one.
        ("web/package.json", "{\"name\": \"web\", \"dependencies\": {\"ui\": \"file:../ui\", \"bare\": \"file:../bare\"}}"),
        ("web/main.js", "import { Button } from \"ui\";\nimport x from \"bare\";\nexport const b = Button;\n"),
        ("ui/package.json", "{\"name\": \"ui\", \"main\": \"index.js\"}"),
        ("ui/index.js", "export function Button() {}\n"),
        ("bare/index.js", "export default 1;\n"),
        // Go: a replace by a local module, and one by a directory without go.mod.
        ("svc/go.mod", "module example.org/svc\n\nrequire (\n\texample.org/lib v0.0.0\n\texample.org/none v0.0.0\n)\n\nreplace example.org/lib => ../lib\n\nreplace example.org/none => ../none\n"),
        ("svc/main.go", "package main\n\nimport (\n\t\"example.org/lib\"\n\t\"example.org/none\"\n)\n\nfunc main() { lib.Run(); none.Run() }\n"),
        ("lib/go.mod", "module example.org/lib\n"),
        ("lib/lib.go", "package lib\n\nfunc Run() {}\n"),
        ("none/none.go", "package none\n\nfunc Run() {}\n"),
        // Python: a path holding a project, and one without pyproject.toml.
        ("py/pyproject.toml", "[project]\nname = \"py\"\n\n[tool.poetry.dependencies]\nshared = { path = \"../shared\" }\nloose = { path = \"../loose\" }\n"),
        ("py/app/main.py", "import shared\nimport loose\n"),
        ("shared/pyproject.toml", "[project]\nname = \"shared\"\n"),
        ("shared/src/shared/__init__.py", ""),
        ("loose/src/loose/__init__.py", ""),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> = [
        "app/src/main.rs -> TOML:app/Cargo.toml:dependency:core (app/Cargo.toml:4)",
        "web/main.js -> JSON:web/package.json:dependency:ui (web/package.json:1)",
        "svc/main.go -> Go Module:svc/go.mod:dependency:example.org/lib (svc/go.mod:4)",
        "py/app/main.py -> TOML:py/pyproject.toml:dependency:shared (py/pyproject.toml:5)",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(links, wanted);
    let local = |path: &str, src: &str| -> Vec<(String, String)> {
        parse(path, src.as_bytes())
            .unwrap()
            .dependencies
            .into_iter()
            .map(|d| (d.name, d.local_path))
            .collect()
    };
    assert_eq!(
        local("go.mod", "module m\nrequire a v1\nrequire b v1\nreplace a => ./a\nreplace b v1 => example.org/b v2\n"),
        [("a".to_owned(), "./a".to_owned()), ("b".to_owned(), String::new())]
    );
    assert_eq!(
        local(
            "package.json",
            "{\"dependencies\": {\"a\": \"link:../a\", \"b\": \"workspace:*\", \"c\": \"^1\"}}"
        ),
        [
            ("a".to_owned(), "../a".to_owned()),
            ("b".to_owned(), String::new()),
            ("c".to_owned(), String::new())
        ]
    );
}

#[test]
fn maven_properties_resolve_through_the_parent_chain() {
    let files = [
        (
            "pom.xml",
            "<project><groupId>com.acme</groupId><artifactId>parent</artifactId>\
<properties><acme.group>${project.groupId}</acme.group><lib.name>lib</lib.name></properties></project>",
        ),
        ("lib/pom.xml", "<project><parent><groupId>com.acme</groupId></parent><artifactId>lib</artifactId></project>"),
        ("lib/src/main/java/com/acme/lib/Util.java", "package com.acme.lib;\npublic class Util {}\n"),
        ("tools/pom.xml", "<project><parent><groupId>com.acme</groupId></parent><artifactId>tools</artifactId></project>"),
        ("tools/src/main/java/com/acme/tools/Tool.java", "package com.acme.tools;\npublic class Tool {}\n"),
        (
            "app/pom.xml",
            "<project><parent><groupId>com.acme</groupId></parent><artifactId>app</artifactId><dependencies>\
<dependency><groupId>${acme.group}</groupId><artifactId>${lib.name}</artifactId></dependency>\
<dependency><groupId>${undefined.group}</groupId><artifactId>tools</artifactId></dependency>\
</dependencies></project>",
        ),
        (
            "app/src/main/java/com/acme/app/App.java",
            "package com.acme.app;\nimport com.acme.lib.Util;\nimport com.acme.tools.Tool;\nclass App {}\n",
        ),
    ];
    let (_, links) = graph(&files, true);
    // `${acme.group}` reads the parent's property, which reads the parent's
    // own groupId; `${undefined.group}` cannot be read, so Tool links nothing.
    let wanted: BTreeSet<String> = [
        "app/src/main/java/com/acme/app/App.java -> XML:app/pom.xml:dependency:${lib.name} (app/pom.xml:1)".to_owned(),
    ]
    .into();
    assert_eq!(links, wanted);
}

#[test]
fn a_file_at_the_repository_root_uses_the_root_manifest() {
    let files = [
        ("package.json", "{\"dependencies\": {\"postgres\": \"^3.0.0\"}}"),
        ("app.ts", "import postgres from \"postgres\";\nexport const db = postgres;\n"),
        ("go.mod", "module example.org/m\nrequire github.com/pkg/errors v0.9.1\n"),
        ("main.go", "package main\n\nimport \"github.com/pkg/errors\"\n\nvar _ = errors.New\n"),
        ("pom.xml", "<project><dependencies><dependency><groupId>org.apache.commons</groupId><artifactId>commons-lang3</artifactId></dependency></dependencies></project>"),
        ("App.java", "import org.apache.commons.lang3.StringUtils;\nclass App {}\n"),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> = [
        "app.ts -> JSON:package.json:dependency:postgres (package.json:1)",
        "main.go -> Go Module:go.mod:dependency:github.com/pkg/errors (go.mod:2)",
        "App.java -> XML:pom.xml:dependency:commons-lang3 (pom.xml:1)",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(links, wanted);
}

#[test]
fn an_external_import_matches_a_group_read_from_properties() {
    let files = [
        (
            "pom.xml",
            "<project><groupId>com.acme</groupId><artifactId>parent</artifactId>\
<properties><commons.group>org.apache.commons</commons.group></properties></project>",
        ),
        (
            "app/pom.xml",
            "<project><parent><groupId>com.acme</groupId></parent><artifactId>app</artifactId><dependencies>\
<dependency><groupId>${commons.group}</groupId><artifactId>commons-lang3</artifactId></dependency>\
<dependency><groupId>${missing.group}</groupId><artifactId>guava</artifactId></dependency>\
</dependencies></project>",
        ),
        (
            "app/src/App.java",
            "import org.apache.commons.lang3.StringUtils;\nimport com.google.common.collect.Lists;\nclass App {}\n",
        ),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> = [
        "app/src/App.java -> XML:app/pom.xml:dependency:commons-lang3 (app/pom.xml:1)".to_owned(),
    ]
    .into();
    assert_eq!(links, wanted);
}

#[test]
fn a_versioned_go_replace_applies_to_that_version_only() {
    let deps = |src: &str| -> Vec<(String, String)> {
        parse("go.mod", src.as_bytes())
            .unwrap()
            .dependencies
            .into_iter()
            .map(|d| (d.name, d.local_path))
            .collect()
    };
    assert_eq!(
        deps(
            "module m\nrequire example.org/lib v1.2.0\nreplace example.org/lib v1.0.0 => ../old\n"
        ),
        [("example.org/lib".to_owned(), String::new())]
    );
    assert_eq!(
        deps(
            "module m\nrequire example.org/lib v1.0.0\nreplace example.org/lib v1.0.0 => ../old\n"
        ),
        [("example.org/lib".to_owned(), "../old".to_owned())]
    );
    // The non-matching replacement does not drop the link.
    let files = [
        ("svc/go.mod", "module example.org/svc\nrequire github.com/pkg/errors v0.9.1\nreplace github.com/pkg/errors v0.8.0 => ../old\n"),
        ("svc/main.go", "package main\n\nimport \"github.com/pkg/errors\"\n\nvar _ = errors.New\n"),
    ];
    let (_, links) = graph(&files, true);
    let wanted: BTreeSet<String> = [
        "svc/main.go -> Go Module:svc/go.mod:dependency:github.com/pkg/errors (svc/go.mod:2)"
            .to_owned(),
    ]
    .into();
    assert_eq!(links, wanted);
}

#[test]
fn an_npm_tarball_is_linked_by_name() {
    let files = [
        (
            "package.json",
            "{\"dependencies\": {\"foo\": \"file:vendor/foo-1.0.0.tgz\", \"bar\": \"file:vendor/bar\"}}",
        ),
        ("main.js", "import foo from \"foo\";\nimport bar from \"bar\";\nexport const x = [foo, bar];\n"),
    ];
    let (_, links) = graph(&files, true);
    // The tarball links by name; the directory without package.json does not.
    let wanted: BTreeSet<String> =
        ["main.js -> JSON:package.json:dependency:foo (package.json:1)".to_owned()].into();
    assert_eq!(links, wanted);
}
