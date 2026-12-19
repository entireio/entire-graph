fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../native/build");
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=spikets");
    println!("cargo:rerun-if-changed={}/libspikets.a", dir.display());
}
