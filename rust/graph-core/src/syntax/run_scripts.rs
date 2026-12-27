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
/// changes directory, holds code the engine does not follow, or defines a
/// command of a runner's name gives none: the path would not be certain.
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
    if effects.opaque || effects.moves || effects.redefines || changes_context(root, src) {
        return vec![];
    }
    sites
        .calls
        .iter()
        .filter(|c| c.script && c.base == Base::Caller)
        .filter(|c| {
            !c.runner
                .as_ref()
                .is_some_and(|r| effects.defines.contains(r))
        })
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

/// Whether the snippet changes its own context anywhere besides a move the
/// shell scopes already report: sources a file (`source`, `.`), assigns the
/// search path or the working directory (`PATH`, `PWD`, `CDPATH`) or defines
/// a function. Shell options (`set -e`) change neither. Any of these makes
/// every script path of the snippet uncertain, wherever it stands.
fn changes_context(root: Node, src: &[u8]) -> bool {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let changes = match n.ty() {
            b"function_definition" => true,
            b"command" => n
                .field(b"name")
                .is_some_and(|c| matches!(c.text(src), b"source" | b".")),
            b"variable_assignment" => n
                .field(b"name")
                .is_some_and(|v| matches!(v.text(src), b"PATH" | b"PWD" | b"CDPATH")),
            _ => false,
        };
        if changes {
            return true;
        }
        stack.extend(n.children());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(text: &str) -> Vec<String> {
        scripts(text).into_iter().map(|s| s.path).collect()
    }

    #[test]
    fn literal_scripts_and_their_runners() {
        let found =
            scripts("set -e\n./scripts/a.sh --flag\nbash tools/b.sh\npython3 tools/c.py x\n");
        let want = [
            ("./scripts/a.sh", None, false, 2),
            ("tools/b.sh", None, true, 3),
            ("tools/c.py", Some("Python"), false, 4),
        ];
        assert_eq!(
            found
                .iter()
                .map(|s| (s.path.as_str(), s.language, s.shell, s.line))
                .collect::<Vec<_>>(),
            want
        );
    }

    #[test]
    fn computed_or_unsure_paths_give_none() {
        for text in [
            "bash \"$DIR/a.sh\"\n",
            "./scripts/*.sh\n",
            "bash $(pwd)/a.sh\n",
            "build.sh\n",
            "# ./scripts/a.sh\necho ./scripts/a.sh\n",
            "cat <<EOF\n./scripts/a.sh\nEOF\n",
        ] {
            assert_eq!(paths(text), Vec::<String>::new(), "{text}");
        }
        for text in [
            "cd sub\n./scripts/a.sh\n",
            "eval \"$X\"\n./scripts/a.sh\n",
            "$CMD\n./scripts/a.sh\n",
            "bash() { :; }\nbash tools/b.sh\n",
        ] {
            assert_eq!(paths(text), Vec::<String>::new(), "{text}");
        }
    }
}
