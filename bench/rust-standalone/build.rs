use std::{env, fs, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-env-changed=TREE_SITTER_DIR");
    let path = env::var_os("TREE_SITTER_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").unwrap()).join(
                "go/pkg/mod/github.com/smacker/go-tree-sitter@v0.0.0-20240827094217-dd81d9e9be82",
            )
        });
    assert!(
        path.join("api.h").exists(),
        "set TREE_SITTER_DIR to the pinned Tree-sitter native sources"
    );
    let mut native = cc::Build::new();
    native
        .warnings(false)
        .flag_if_supported("-std=gnu11")
        .opt_level(2);
    for dir in [
        "",
        "javascript",
        "typescript/typescript",
        "typescript/tsx",
        "golang",
        "bash",
        "python",
        "ruby",
        "yaml",
        "protobuf",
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
    for name in ["objc", "perl", "rust"] {
        let dir = PathBuf::from("../../internal/sem/grammars").join(name);
        println!("cargo:rerun-if-changed={}", dir.display());
        native.file(dir.join("parser.c"));
        if dir.join("scanner.c").exists() {
            native.file(dir.join("scanner.c"));
        }
    }
    native.compile("grammars");
    cc::Build::new()
        .cpp(true)
        .warnings(false)
        .flag_if_supported("-std=c++14")
        .file(path.join("yaml/scanner.cc"))
        .compile("yaml_scan");
}
