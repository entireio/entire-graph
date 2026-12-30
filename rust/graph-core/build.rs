use std::{env, fs, path::PathBuf};
// The identity revisions are files in internal/identity/revisions, shared with
// the Go host, which embeds the same files. Generate them as constants.
fn identity_revisions() {
    let root = PathBuf::from("../../internal/identity/revisions");
    println!("cargo:rerun-if-changed={}", root.display());
    let read = |path: &PathBuf| {
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(path).unwrap();
        let (mut language, mut revision) = (None, None);
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match line.split_once(':').map(|(k, v)| (k.trim(), v.trim())) {
                Some(("language", value)) if language.is_none() => {
                    language = Some(value.to_string())
                }
                Some(("revision", value)) if revision.is_none() => {
                    revision = Some(value.to_string())
                }
                _ => panic!("{}: unexpected line {line:?}", path.display()),
            }
        }
        let revision = revision.unwrap_or_else(|| panic!("{}: no revision", path.display()));
        assert!(
            !revision.is_empty()
                && revision.len() <= 9
                && !revision.starts_with('0')
                && revision.bytes().all(|b| b.is_ascii_digit()),
            "{}: revision {revision:?} is not a decimal counter",
            path.display()
        );
        (language, revision)
    };
    let (_, core) = read(&root.join("core"));
    let mut languages = Vec::new();
    let mut dialects = std::collections::BTreeMap::new();
    let dir = root.join("languages");
    println!("cargo:rerun-if-changed={}", dir.display());
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let (language, revision) = read(&path);
        let language = language.unwrap_or_else(|| panic!("{}: no language", path.display()));
        let slug = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .replace('-', "_")
            .to_uppercase();
        assert!(
            dialects.insert(language.clone(), slug).is_none(),
            "duplicate language: {language}"
        );
        languages.push((language, revision));
    }
    family_registry(dialects);
    languages.sort();
    let mut out = format!("pub(crate) const CORE: &str = {core:?};\npub(crate) const LANGUAGES: &[(&str, &str)] = &[\n");
    for (language, revision) in &languages {
        out.push_str(&format!("    ({language:?}, {revision:?}),\n"));
    }
    out.push_str("];\n");
    let target = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("identity_revisions.rs");
    fs::write(target, out).unwrap();
}

// The same family list is embedded by Go. Require a concrete extraction
// policy for every revision, and exactly one owner per language.
fn family_registry(mut dialects: std::collections::BTreeMap<String, String>) {
    let manifest = "../../internal/identity/families.txt";
    println!("cargo:rerun-if-changed={manifest}");
    let mut modules = String::new();
    let mut dispatch = String::new();
    let mut stages = [
        ("calls", "bindings", String::new(), String::new()),
        ("call_policy", "call_rules", String::new(), String::new()),
        (
            "member_policy",
            "member_policy",
            String::new(),
            String::new(),
        ),
        ("type_policy", "type_policy", String::new(), String::new()),
        ("symbols", "symbol_rules", String::new(), String::new()),
    ];
    let families = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/next/lang");
    // Adding or removing an optional stage must invalidate the registry.
    println!("cargo:rerun-if-changed={}", families.display());
    let mut names = Vec::new();
    for line in fs::read_to_string(manifest).unwrap().lines() {
        let (family, languages) = line.split_once('|').expect("family|languages");
        assert!(family.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        assert!(!family.is_empty() && !names.contains(&family.to_owned()));
        names.push(family.to_owned());
        let path = families.join(family).join("extract.rs");
        for (stage, _, declarations, arms) in &mut stages {
            let source = path.with_file_name(format!("{stage}.rs"));
            if source.is_file() {
                declarations.push_str(&format!("#[path = {source:?}] mod {family};\n"));
                let pattern = languages
                    .split(',')
                    .map(|name| format!("{name:?}"))
                    .collect::<Vec<_>>()
                    .join(" | ");
                arms.push_str(&format!("{pattern} => {family}::rules(language),\n"));
            }
        }
        modules.push_str(&format!("#[path = {path:?}] mod {family};\n"));
        for name in languages.split(',') {
            let constant = dialects
                .remove(name)
                .unwrap_or_else(|| panic!("unknown or repeated family language {name}"));
            dispatch.push_str(&format!(
                "{name:?} => ({family:?}, &{family}::{constant}),\n"
            ));
        }
    }
    assert!(dialects.is_empty(), "unassigned languages: {dialects:?}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (_, target, declarations, arms) in stages {
        fs::write(
            out.join(format!("{target}.rs")),
            format!(
                "{declarations}
             pub(super) fn rules(language: &str) -> Rules {{
                 match language {{ {arms} _ => Rules::default() }}
             }}"
            ),
        )
        .unwrap();
    }
    let target = out.join("families.rs");
    fs::write(
        target,
        format!(
            "{modules}
        pub(crate) const FAMILIES: &[&str] = &{names:?};
        pub(crate) fn lookup(language: &str) -> Option<(&'static str, &'static Backend)> {{
            Some(match language {{ {dispatch} _ => return None }})
        }}"
        ),
    )
    .unwrap();
}

// Shader source is embedded at build time, never fetched by the companion.
// Non-Apple targets and explicit portable builds have no Metal linkage.
fn accelerator() {
    println!("cargo:rustc-check-cfg=cfg(metal_gpu)");
    println!("cargo:rustc-check-cfg=cfg(live_metal)");
    println!("cargo:rerun-if-env-changed=ENTIRE_GRAPH_EMBED_SESSION");
    println!("cargo:rerun-if-env-changed=ENTIRE_GRAPH_NO_METAL");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
        || env::var_os("ENTIRE_GRAPH_NO_METAL").is_some()
    {
        return;
    }
    let dir = PathBuf::from("src/next/gpu");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut native = cc::Build::new();
    native
        .cpp(true)
        .std("c++17")
        .flag("-fobjc-arc")
        .include(&out);
    println!("cargo:rerun-if-changed={}", dir.join("gpu.h").display());
    for name in [
        "source",
        "resolution",
        "frontend",
        "readback",
        "bind",
        "ordinals",
    ] {
        let path = dir.join(format!("{name}.metal"));
        println!("cargo:rerun-if-changed={}", path.display());
        let source = fs::read_to_string(path).unwrap();
        let header =
            format!("static const char graph_{name}_metal[] = R\"metal({source})metal\";\n");
        fs::write(out.join(format!("{name}_metal.h")), header).unwrap();
    }
    for name in [
        "gpu.mm",
        "extract.mm",
        "resolution.mm",
        "frontend.mm",
        "bind.mm",
        "ordinals.mm",
    ] {
        let path = dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        native.file(path);
    }
    // The local interactive experiment can consume private edge buffers
    // without opening a second process. Ordinary builds remain self-contained.
    if env::var_os("ENTIRE_GRAPH_EMBED_SESSION").as_deref() == Some(std::ffi::OsStr::new("1")) {
        let resident = PathBuf::from("../../experiments/persistent-metal/impact/resident");
        for file in [
            "compact.hpp",
            "incremental.hpp",
            "short_rows.hpp",
            "typed.hpp",
            "session.cpp",
        ] {
            println!("cargo:rerun-if-changed={}", resident.join(file).display());
        }
        for name in ["compact", "incremental"] {
            let path = resident.join(format!("{name}.metal"));
            println!("cargo:rerun-if-changed={}", path.display());
            let source = fs::read_to_string(&path).unwrap();
            fs::write(
                out.join(format!("{name}_metal.h")),
                format!("static const char {name}_src[] = R\"metal({source})metal\";\n"),
            )
            .unwrap();
        }
        native.include(resident).define("GRAPH_LIVE", None);
        println!("cargo:rustc-cfg=live_metal");
    }
    native.compile("graph_metal");
    println!("cargo:rustc-link-lib=framework=Metal");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-cfg=metal_gpu");
}

fn main() {
    identity_revisions();
    accelerator();
    println!("cargo:rerun-if-env-changed=TREE_SITTER_DIR");
    let path = PathBuf::from(
        env::var_os("TREE_SITTER_DIR")
            .expect("set TREE_SITTER_DIR to the unpacked go-tree-sitter module pinned by go.mod"),
    );
    assert!(
        path.join("api.h").exists(),
        "set TREE_SITTER_DIR to the pinned Tree-sitter native sources"
    );
    // Each grammar ships its own Tree-sitter parser.h. Build the vendored
    // grammars with their own include root so angle-bracket includes (Dart)
    // and quoted includes both resolve to the pinned header.
    let mut vendored = Vec::new();
    let mut native = cc::Build::new();
    // The Go host builds the topology probe from its package directory, where
    // the Go build cache tracks it; compile that same file here.
    for source in [
        "../../internal/physicalcpu/physicalcpu.c",
        "worker_memory.c",
    ] {
        println!("cargo:rerun-if-changed={source}");
        native.file(source);
    }
    native
        .warnings(false)
        .flag_if_supported("-std=gnu11")
        .opt_level(2);
    for dir in [
        "",
        "c",
        "cpp",
        "javascript",
        "typescript/typescript",
        "typescript/tsx",
        "golang",
        "bash",
        "python",
        "ruby",
        "yaml",
        "protobuf",
        "cue",
        "elixir",
        "hcl",
        "java",
        "kotlin",
        "lua",
        "ocaml",
        "php",
        "scala",
    ] {
        let dir = path.join(dir);
        println!("cargo:rerun-if-changed={}", dir.display());
        for entry in fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            if p.extension().and_then(|v| v.to_str()) == Some("c")
                && p.file_name().unwrap() != "bindings.c"
            {
                native.file(p);
            }
        }
    }
    for (name, path) in [("rattle", "rattle"), ("antt", "rattle/antt")] {
        let dir = PathBuf::from("../../internal/sem/grammars").join(path);
        println!("cargo:rerun-if-changed={}", dir.display());
        vendored.push((name, dir));
    }
    for name in [
        "objc", "perl", "rust", "clojure", "csharp", "dart", "erlang", "fsharp", "haskell",
        "julia", "r", "swift", "sql", "zig", "blood",
    ] {
        let dir = PathBuf::from("../../internal/sem/grammars").join(name);
        println!("cargo:rerun-if-changed={}", dir.display());
        vendored.push((name, dir));
    }
    {
        let dir = "../../internal/sem/zsh";
        let path = PathBuf::from(dir);
        println!("cargo:rerun-if-changed={dir}");
        native
            .file(path.join("parser.c"))
            .file(path.join("scanner.c"));
    }
    std::thread::scope(|scope| {
        // Keep a bound on native compilation. Several generated parsers are
        // tens of MB and compiling one process per grammar can exhaust RAM.
        for group in vendored.chunks(5) {
            scope.spawn(move || {
                for (name, dir) in group {
                    let mut grammar = cc::Build::new();
                    grammar
                        .warnings(false)
                        .flag_if_supported("-std=gnu11")
                        .opt_level(2)
                        .include(dir);
                    // Rattle's scanner includes parser.c to share its Unicode tables.
                    if *name != "rattle" {
                        grammar.file(dir.join("parser.c"));
                    }
                    if dir.join("scanner.c").exists() {
                        grammar.file(dir.join("scanner.c"));
                    }
                    grammar.compile(&format!("grammar_{name}"));
                }
            });
        }
        native.compile("grammars");
    });
    cc::Build::new()
        .cpp(true)
        // The companion runs without PATH. Ask rustc for a static MinGW
        // C++ runtime at the library itself, since its -Bdynamic can
        // override a general -static link argument.
        .cpp_link_stdlib_static(env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-gnu"))
        .warnings(false)
        .flag_if_supported("-std=c++14")
        .file(path.join("yaml/scanner.cc"))
        .compile("yaml_scan");
}
