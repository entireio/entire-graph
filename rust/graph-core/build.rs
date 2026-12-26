use std::{env, fs, path::PathBuf};
fn main() {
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
    for name in [
        "objc", "perl", "rust", "clojure", "csharp", "dart", "erlang", "fsharp", "haskell",
        "julia", "r", "swift", "sql", "zig",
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
                        .include(dir)
                        .file(dir.join("parser.c"));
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
