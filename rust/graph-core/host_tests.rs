#[cfg(all(windows, not(all(target_arch = "x86_64", target_env = "gnu"))))]
compile_error!("Windows inventory tests require the x86_64-pc-windows-gnu release target");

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
