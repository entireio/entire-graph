//! The scripts a shell snippet held inside another file runs, such as the
//! `run:` text of a CI workflow step. The snippet is parsed as Bash and read
//! by the same module-site pass a Bash file gets.
use super::bash_scopes::Base;
use super::*;

/// A script a snippet runs by a literal path: directly, or as the first
/// argument of an interpreter such as `bash` or `python3`.
#[derive(Debug, PartialEq)]
pub(crate) struct Script {
    pub path: String,
    /// The language the interpreter reads, `None` for a script run directly.
    pub language: Option<&'static str>,
    /// Whether `bash` or `sh` runs it, so it is a shell script.
    pub shell: bool,
    /// The line of the snippet it is run on, from 1.
    pub line: usize,
}

/// The scripts `text` runs by a literal path. A snippet that does not parse,
/// holds code the engine does not follow, or anywhere changes its own
/// context (moves, sources a file, defines a function or alias, assigns the
/// search path or working directory) gives none: the path would not be
/// certain.
pub(crate) fn scripts(text: &str) -> Vec<Script> {
    let Some((lang, grammar)) = grammar_for("Bash", "run.sh", false, false) else {
        return vec![];
    };
    let mut parser = Parser::new(grammar);
    let src = text.as_bytes();
    let mut masked = module_sites::parse_text(lang, src);
    let Some(tree) = dialect::parse(&mut parser, (lang, "run.sh"), src, &mut masked) else {
        return vec![];
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return vec![];
    }
    let Some(sites) = module_sites::collect(root, src, lang) else {
        return vec![];
    };
    let Some(effects) = sites.shell.as_ref().map(|s| &s.effects) else {
        return vec![];
    };
    // A block that anywhere changes its own context gives no script edge: it
    // moves, sources a file, defines a function or alias, or assigns the
    // search path or the working directory. Each is read from the shell
    // scopes, after `builtin`, `command` and `time` are unwrapped.
    if effects.opaque
        || effects.moves
        || effects.sources_file
        || effects.redefines
        || !effects.defines.is_empty()
        || ["PATH", "PWD", "CDPATH"]
            .iter()
            .any(|n| effects.names.contains(*n))
    {
        return vec![];
    }
    sites
        .calls
        .iter()
        .filter(|c| c.script && c.base == Base::Caller)
        .filter(|c| !c.name.contains(['*', '?', '[', ']', '{', '}', '~']))
        // A bare name run directly is looked up on the search path.
        .filter(|c| c.runner.is_some() || c.name.contains('/'))
        .map(|c| Script {
            path: c.name.clone(),
            language: c.language,
            shell: matches!(c.runner.as_deref(), Some("bash" | "sh")),
            line: c.line,
        })
        .collect()
}
