fn git(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    console::hide_if_detached(&mut cmd);
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(name);
        }
    }
    // Match gitutil.gitSubprocessEnvironment. Repository-local config still
    // applies even when global/system config and inherited overrides are gone.
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    cmd.current_dir(root)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", null)
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "log.showSignature=false",
            "-c",
            "core.excludesFile=",
            "-c",
            "core.attributesFile=",
            "-c",
            "submodule.recurse=false",
            "-c",
            "log.mailmap=false",
            "-c",
            &format!("diff.orderFile={null}"),
        ]);
    cmd
}

// Inspect the actual command, without invoking Git or contacting a remote.
#[test]
fn standalone_git_disables_transport_and_lazy_fetch() {
    use std::ffi::OsStr;

    let cmd = git(Path::new("."));
    let env: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
    for (key, value) in [
        ("GIT_ALLOW_PROTOCOL", ""),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        (
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        ),
    ] {
        assert_eq!(
            env.get(OsStr::new(key)),
            Some(&Some(OsStr::new(value))),
            "{key}"
        );
    }
    let args: Vec<_> = cmd.get_args().collect();
    for option in ["submodule.recurse=false", "core.fsmonitor=false"] {
        assert!(
            args.windows(2).any(|pair| pair == ["-c", option]),
            "{option}"
        );
    }
}
