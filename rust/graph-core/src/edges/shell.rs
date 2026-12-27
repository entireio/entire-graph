//! Shell commands have no parentheses. Track command position separately
//! from the generic expression scanner, including substitutions and heredocs.
use super::scip;
use std::collections::BTreeMap;

fn quote_end(bytes: &[u8], start: usize) -> usize {
    let q = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        let c = bytes[i];
        i += 1;
        if c == q || c == b'\n' {
            break;
        }
        if c == b'\\' && q == b'"' {
            i += 1;
        }
    }
    i
}

fn closing(bytes: &[u8], start: usize, open: u8, close: u8) -> usize {
    let mut depth = 0;
    for (i, &c) in bytes.iter().enumerate().skip(start) {
        if c == open {
            depth += 1;
        }
        if c == close {
            depth -= 1;
        }
        if depth == 0 || (open == b'{' && c == b'\n') {
            return i + 1;
        }
    }
    bytes.len()
}

fn heredoc(bytes: &[u8], start: usize) -> usize {
    if bytes.get(start) == Some(&b'<') {
        return start;
    }
    let mut j = start;
    while matches!(
        bytes.get(j),
        Some(b'-' | b' ' | b'\t' | b'\'' | b'"' | b'\\')
    ) {
        j += 1
    }
    let begin = j;
    while bytes
        .get(j)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        j += 1
    }
    let delimiter = &bytes[begin..j];
    if delimiter.is_empty() {
        return start;
    }
    while let Some(n) = bytes[j..].iter().position(|&b| b == b'\n') {
        j += n + 1;
        while bytes.get(j) == Some(&b'\t') {
            j += 1
        }
        if bytes[j..].starts_with(delimiter)
            && matches!(bytes.get(j + delimiter.len()), None | Some(b'\r' | b'\n'))
        {
            return j + delimiter.len();
        }
    }
    bytes.len()
}

#[derive(Default)]
struct State {
    command: bool,
    skip: bool,
    tainted: bool,
    start: Option<usize>,
    word: Vec<u8>,
}
impl State {
    fn flush<'a>(
        &mut self,
        source: &'a str,
        i: usize,
        out: &mut BTreeMap<&'a str, bool>,
        tokens: Option<&mut scip::Tokens>,
    ) {
        let Some(start) = self.start.take() else {
            return;
        };
        let clean = !std::mem::take(&mut self.tainted);
        if std::mem::take(&mut self.skip) {
            self.command = false;
            return;
        }
        if !self.command {
            return;
        }
        let Ok(word) = std::str::from_utf8(&self.word) else {
            return;
        };
        if matches!(
            word,
            "if" | "then"
                | "elif"
                | "else"
                | "fi"
                | "for"
                | "while"
                | "until"
                | "do"
                | "done"
                | "case"
                | "esac"
                | "select"
                | "time"
                | "coproc"
                | "in"
                | "!"
                | "[["
                | "["
                | "{"
                | "}"
                | "]]"
                | "]"
        ) {
            return;
        }
        if word == "function" {
            self.skip = true;
            return;
        }
        self.command = false;
        // A standalone quoted argument can leave the legacy name scanner
        // tainted until the next word. Preserve its name set, but retain a
        // separate, literal command word for an already resolved edge.
        let measured_word = tokens.is_some()
            && source.as_bytes().get(start..i) == Some(self.word.as_slice())
            && matches!(
                start.checked_sub(1).map(|p| source.as_bytes()[p]),
                None | Some(b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' | b'(' | b'`')
            );
        if (clean || measured_word)
            && !matches!(
                word,
                "return"
                    | "exit"
                    | "break"
                    | "continue"
                    | "local"
                    | "declare"
                    | "typeset"
                    | "readonly"
                    | "export"
                    | "unset"
                    | "shift"
                    | "set"
                    | "let"
                    | "eval"
                    | "exec"
                    | "source"
                    | "."
                    | "trap"
                    | "wait"
                    | "read"
                    | "getopts"
                    | "hash"
                    | "umask"
                    | "echo"
                    | "printf"
                    | "print"
                    | "test"
                    | "true"
                    | "false"
                    | "cd"
                    | "pushd"
                    | "popd"
                    | "dirs"
                    | "builtin"
                    | "command"
                    | "type"
                    | "which"
                    | "alias"
                    | "unalias"
                    | "sudo"
                    | "env"
                    | "exec_env"
                    | "setopt"
                    | "unsetopt"
                    | "emulate"
                    | "autoload"
                    | "bindkey"
                    | "zle"
                    | "compdef"
                    | "zstyle"
                    | "zmodload"
                    | "zparseopts"
                    | "vared"
                    | "whence"
            )
            && re!(r"^[A-Za-z_][A-Za-z0-9_.:+-]*$").is_match(word)
        {
            if clean {
                out.insert(&source[start..i], false);
            }
            if let Some(tokens) = tokens {
                tokens.push(&source[start..i], start);
            }
        }
    }
}

pub fn scan<'a>(
    source: &'a str,
    out: &mut BTreeMap<&'a str, bool>,
    mut tokens: Option<&mut scip::Tokens>,
) {
    let mut state = State {
        command: true,
        ..Default::default()
    };
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1);
        match c {
            b' ' | b'\t' => state.flush(source, i, out, tokens.as_deref_mut()),
            b'\n' | b'\r' => {
                state.flush(source, i, out, tokens.as_deref_mut());
                state.command = true;
                state.skip = false;
            }
            b'#' if state.start.is_none() => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1
                }
                continue;
            }
            b'\'' | b'"' => {
                state.tainted = true;
                i = quote_end(bytes, i);
                continue;
            }
            b'$' if next == Some(&b'(') => {
                state.flush(source, i, out, tokens.as_deref_mut());
                state.command = true;
                i += 2;
                continue;
            }
            b'$' => {
                state.tainted = true;
                if next == Some(&b'{') {
                    i = closing(bytes, i + 1, b'{', b'}');
                    continue;
                }
            }
            b';' | b'|' | b'&' | b'(' | b'\x60' => {
                state.flush(source, i, out, tokens.as_deref_mut());
                state.command = true;
            }
            b')' | b'>' | b'<' => {
                state.flush(source, i, out, tokens.as_deref_mut());
                state.command = false;
                if c == b'<' && next == Some(&b'<') {
                    i = heredoc(bytes, i + 2);
                    continue;
                }
            }
            b'=' if state.command && state.start.is_some() && !state.skip => {
                state.start = None;
                state.word.clear();
                state.tainted = false;
                if next == Some(&b'(') {
                    i = closing(bytes, i + 1, b'(', b')');
                    continue;
                }
                i += 1;
                while i < bytes.len()
                    && !matches!(bytes[i], b' ' | b'\t' | b'\n' | b';')
                    && !bytes[i..].starts_with(b"$(")
                {
                    if matches!(bytes[i], b'\'' | b'"') {
                        i = quote_end(bytes, i)
                    } else {
                        i += 1
                    }
                }
                continue;
            }
            _ => {
                if state.start.is_none() {
                    state.word.clear();
                    state.start = Some(i);
                }
                state.word.push(c);
                state.tainted |= matches!(c, b'#' | b'=');
            }
        }
        i += 1;
    }
    state.flush(source, source.len(), out, tokens);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_only_include_shell_command_words() {
        let source = "echo '🐍 run'; run run; run # run\r\n";
        let mut tokens = scip::Tokens::default();
        let mut measured = BTreeMap::new();
        scan(source, &mut measured, Some(&mut tokens));
        let mut native = BTreeMap::new();
        scan(source, &mut native, None);
        assert_eq!(measured, native);
        let starts: Vec<_> = source.match_indices("run").map(|(i, _)| i).collect();
        assert_eq!(tokens.offsets("run"), &[starts[1], starts[3]]);
    }
}
