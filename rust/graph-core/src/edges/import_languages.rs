// A name bound through an import reaches only a module the importing
// language can load. A same-named file in another language leaves the
// binding exactly as it is when no file of that name exists (#3581).
use super::*;

fn snapshot(files: &[(&str, &str)], full: bool) -> Vec<Relation> {
    let mut inv = Inventory {
        full,
        key: "local/unit".into(),
        files: files
            .iter()
            .map(|(path, text)| File {
                id: format!("file:{path}"),
                path: (*path).into(),
                language: crate::inventory::path_language(path)
                    .unwrap_or_default()
                    .into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    let mut rows = Vec::new();
    resolve(&inv, &mut |r| rows.push(r));
    rows
}

// Every relation leaving the importing file or its declarations.
fn outgoing(rows: &[Relation], importer: &str) -> Vec<String> {
    let mut out: Vec<_> = rows
        .iter()
        .filter(|r| !matches!(r.kind.as_str(), "DEFINES" | "CONTAINS"))
        .filter(|r| {
            r.from_id == format!("file:{importer}") || r.from_id.contains(&format!(":{importer}:"))
        })
        .map(|r| format!("{} {} -> {} {}", r.kind, r.from_id, r.to_id, r.resolution))
        .collect();
    out.sort();
    out
}

fn into(rows: &[Relation], path: &str) -> Vec<String> {
    rows.iter()
        .filter(|r| !matches!(r.kind.as_str(), "DEFINES" | "CONTAINS"))
        .filter(|r| r.to_id.contains(&format!(":{path}:")) || r.to_id == format!("file:{path}"))
        .filter(|r| !r.from_id.contains(&format!(":{path}:")))
        .map(|r| format!("{} {} -> {}", r.kind, r.from_id, r.to_id))
        .collect()
}

// The importer's relations with the other-language module present equal
// those with no module at all, and nothing reaches the other module.
fn same_as_missing(importer: (&str, &str), module: (&str, &str)) {
    for full in [false, true] {
        let with = snapshot(&[importer, module], full);
        let without = snapshot(&[importer], full);
        assert_eq!(
            into(&with, module.0),
            Vec::<String>::new(),
            "full={full}: {with:#?}"
        );
        assert_eq!(
            outgoing(&with, importer.0),
            outgoing(&without, importer.0),
            "full={full}"
        );
    }
}

fn resolved(rows: &[Relation], kind: &str, from: &str, to: &str) {
    let r = rows
        .iter()
        .find(|r| r.kind == kind && r.from_id.ends_with(from) && r.to_id.ends_with(to))
        .unwrap_or_else(|| panic!("{kind} {from} -> {to}: {rows:#?}"));
    assert_eq!(r.resolution, "import_resolved", "{r:?}");
}

#[test]
fn python_import_never_binds_a_typescript_class() {
    let user = "from models import User\ndef use_run(u: User):\n    return User()\n";
    same_as_missing(
        ("use.py", user),
        ("models.ts", "export class User { name = ''; }\n"),
    );
    // The placeholder is the one an absent module gives.
    let rows = snapshot(&[("use.py", user)], true);
    assert!(
        outgoing(&rows, "use.py")
            .iter()
            .any(|r| r.contains("-> external:symbol:models.User import_external")),
        "{rows:#?}"
    );
}

#[test]
fn python_import_never_binds_a_typescript_function() {
    same_as_missing(
        (
            "use.py",
            "from models import helper\ndef use_run():\n    return helper()\n",
        ),
        ("models.ts", "export function helper() { return 1; }\n"),
    );
}

#[test]
fn python_module_import_and_aliases_never_bind_typescript() {
    let module = (
        "models.ts",
        "export function helper() { return 1; }\nexport class User { name = ''; }\n",
    );
    same_as_missing(
        (
            "use.py",
            "import models\ndef use_run():\n    models.User()\n    return models.helper()\n",
        ),
        module,
    );
    same_as_missing(
        (
            "use.py",
            "from models import helper as h\ndef use_run():\n    return h()\n",
        ),
        module,
    );
}

#[test]
fn relative_python_import_never_binds_typescript() {
    let user = "from .models import helper\nfrom . import models\ndef use_run():\n    models.helper()\n    return helper()\n";
    for full in [false, true] {
        let files = [
            ("pkg/__init__.py", ""),
            ("pkg/use.py", user),
            ("pkg/models.ts", "export function helper() { return 1; }\n"),
        ];
        let with = snapshot(&files, full);
        let without = snapshot(&files[..2], full);
        assert_eq!(into(&with, "pkg/models.ts"), Vec::<String>::new());
        assert_eq!(
            outgoing(&with, "pkg/use.py"),
            outgoing(&without, "pkg/use.py")
        );
    }
}

#[test]
fn typescript_import_never_binds_a_python_function() {
    let module = (
        "models.py",
        "def helper(): return 1\nclass User:\n    pass\n",
    );
    same_as_missing(
        (
            "use.ts",
            "import { helper } from './models';\nexport function run() { return helper(); }\n",
        ),
        module,
    );
    same_as_missing(
        (
            "use.ts",
            "import * as models from './models';\nexport function run() { new models.User(); return models.helper(); }\n",
        ),
        module,
    );
}

#[test]
fn javascript_import_and_require_never_bind_a_python_function() {
    let module = ("models.py", "def helper(): return 1\n");
    same_as_missing(
        (
            "use.js",
            "import { helper } from './models';\nexport function run() { return helper(); }\n",
        ),
        module,
    );
    same_as_missing(
        (
            "use.js",
            "const { helper } = require('./models');\nconst m = require('./models');\nfunction run() { m.helper(); return helper(); }\nmodule.exports = { run };\n",
        ),
        module,
    );
}

#[test]
fn same_language_and_interoperating_imports_still_bind() {
    for full in [false, true] {
        let rows = snapshot(
            &[
                (
                    "use.py",
                    "from models import User\ndef use_run(u: User):\n    return User()\n",
                ),
                ("models.py", "class User:\n    pass\n"),
            ],
            full,
        );
        resolved(
            &rows,
            "CONSTRUCTS",
            "use.py:function:use_run",
            "models.py:class:User",
        );

        let rows = snapshot(
            &[
                (
                    "use.ts",
                    "import { helper } from './models';\nexport function run() { return helper(); }\n",
                ),
                ("models.ts", "export function helper() { return 1; }\n"),
            ],
            full,
        );
        resolved(
            &rows,
            "CALLS",
            "use.ts:function:run",
            "models.ts:function:helper",
        );

        // JavaScript and TypeScript interoperate by import.
        let rows = snapshot(
            &[
                (
                    "use.js",
                    "import { helper } from './models';\nexport function run() { return helper(); }\n",
                ),
                ("models.ts", "export function helper() { return 1; }\n"),
            ],
            full,
        );
        resolved(
            &rows,
            "CALLS",
            "use.js:function:run",
            "models.ts:function:helper",
        );
    }
}

#[test]
fn a_python_and_a_typescript_module_of_one_name_each_keep_their_importers() {
    // Both modules exist: each importer binds its own language's module.
    for full in [false, true] {
        let rows = snapshot(
            &[
                (
                    "use.py",
                    "from models import helper\ndef use_run():\n    return helper()\n",
                ),
                ("models.py", "def helper(): return 1\n"),
                (
                    "use.ts",
                    "import { helper } from './models';\nexport function run() { return helper(); }\n",
                ),
                ("models.ts", "export function helper() { return 1; }\n"),
            ],
            full,
        );
        resolved(
            &rows,
            "CALLS",
            "use.py:function:use_run",
            "models.py:function:helper",
        );
        resolved(
            &rows,
            "CALLS",
            "use.ts:function:run",
            "models.ts:function:helper",
        );
        let crossed = |from: &str, to: &str| {
            rows.iter()
                .any(|r| r.kind == "CALLS" && r.from_id.contains(from) && r.to_id.contains(to))
        };
        assert!(!crossed(":use.py:", ":models.ts:"), "{rows:#?}");
        assert!(!crossed(":use.ts:", ":models.py:"), "{rows:#?}");
    }
}

#[test]
fn importable_languages_follow_the_importer() {
    let can = imports::importable;
    assert!(can("use.py", "models.py"));
    assert!(can("use.py", "models.pyi"));
    // Native extension modules.
    assert!(can("use.py", "models.c"));
    assert!(can("use.py", "models.cpp"));
    assert!(!can("use.py", "models.ts"));
    assert!(!can("use.py", "models.js"));
    assert!(!can("use.py", "models.rb"));
    // A file of no known language is not a Python module.
    assert!(!can("use.py", "models.unknownext"));

    assert!(can("use.ts", "models.ts"));
    assert!(can("use.ts", "models.js"));
    assert!(can("use.js", "models.ts"));
    assert!(can("Use.vue", "models.ts"));
    assert!(!can("use.ts", "models.py"));
    assert!(!can("use.js", "models.py"));
    assert!(!can("use.jsx", "models.go"));

    assert!(can("main.go", "models/models.go"));
    assert!(can("main.go", "native.c"));
    assert!(!can("main.go", "app/models.py"));

    assert!(can("Use.kt", "com/acme/Models.java"));
    assert!(can("Use.java", "com/acme/Models.kt"));
    assert!(!can("Use.java", "com/acme/Models.py"));

    assert!(can("Use.swift", "Models.h"));
    assert!(can("Use.swift", "Models.m"));
    assert!(can("Use.swift", "Models.swift"));
    assert!(!can("Use.swift", "Models.py"));

    // An importer outside the table keeps the path match.
    assert!(can("use.rb", "models.py"));
}

#[test]
fn an_other_language_match_keeps_an_ambiguous_import_unresolved() {
    // A same-named declaration in another language still makes the path
    // match ambiguous, so the call stays external as on main.
    for full in [false, true] {
        let rows = snapshot(
            &[
                (
                    "frobnicate.c",
                    "int compute(int value) { return value + 1; }\n",
                ),
                (
                    "lib/frobnicate.ts",
                    "export function compute(v) { return v + 1; }\n",
                ),
                (
                    "app.py",
                    "from frobnicate import compute\ndef run():\n    return compute(1)\n",
                ),
            ],
            full,
        );
        let calls: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.ends_with("app.py:function:run"))
            .map(|r| r.to_id.as_str())
            .collect();
        // The fast profile emits no placeholder for an unbound call.
        let expected: &[&str] = if full {
            &["external:symbol:frobnicate.compute"]
        } else {
            &[]
        };
        assert_eq!(calls, expected, "full={full}");
    }
    // Control: the C module alone is a native extension the import binds.
    for full in [false, true] {
        let rows = snapshot(
            &[
                (
                    "frobnicate.c",
                    "int compute(int value) { return value + 1; }\n",
                ),
                (
                    "app.py",
                    "from frobnicate import compute\ndef run():\n    return compute(1)\n",
                ),
            ],
            full,
        );
        resolved(
            &rows,
            "CALLS",
            "app.py:function:run",
            "frobnicate.c:function:compute",
        );
    }
}

#[test]
fn static_receivers_through_an_import_never_cross_languages() {
    same_as_missing(
        (
            "use.py",
            "from models import User\ndef use_run(u: User) -> User:\n    User.create()\n    return u\n",
        ),
        (
            "models.ts",
            "export class User { static create() { return new User(); } }\n",
        ),
    );
    same_as_missing(
        (
            "use.ts",
            "import { User } from './models';\nexport function run(u: User): User { User.create(); return u; }\n",
        ),
        (
            "models.py",
            "class User:\n    @staticmethod\n    def create():\n        return User()\n",
        ),
    );
}
