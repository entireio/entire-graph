// The library remains the production engine. Compile the independent
// family engine in the binary crate, sharing only the native runtime
// and the platform, inventory and wire contracts.
include!("next/engine.rs");

fn main() -> std::io::Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--parse-worker")
    {
        return syntax::isolation::serve();
    }
    next::validate()?;
    if next::enabled()
        || std::env::args_os()
            .nth(1)
            .is_some_and(|mode| mode == "--next-families-v1")
    {
        run()
    } else {
        graph_core::run()
    }
}
