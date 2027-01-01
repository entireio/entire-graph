// Standard library only. Keep the same test paths as the standalone binary.
#[path = "src"]
mod inventory {
    use std::path::Path;
    use std::process::Command;

    #[cfg(windows)]
    #[path = "shared/console.rs"]
    mod console;
    #[path = "inventory/platform.rs"]
    mod platform;

    include!("src/next/input/git.rs");
}
