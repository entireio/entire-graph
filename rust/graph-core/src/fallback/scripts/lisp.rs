//! Read top-level forms without evaluating reader macros. Each list token
//! carries the index just past its closing parenthesis, so skipping quoted
//! data, parameter lists and nested forms never needs recursive traversal.
use super::*;

struct Token<'a> {
    text: &'a str,
    line: usize,
    next: usize,
}

fn tokens(src: &str) -> Result<Vec<Token<'_>>, String> {
    let mut out: Vec<Token> = Vec::new();
    let mut stack = Vec::<usize>::new();
    let (mut line, mut comment) = (1, 0);
    let mut offset = 0;
    while offset < src.len() {
        // Inside a block comment only nesting delimiters are meaningful.
        // A semicolon or an unmatched quote must not hide a closing |#.
        let pattern = if comment > 0 {
            re!(r"#\||\|#|[^#|]+|[#|]")
        } else {
            re!(
                r##"(?s);[^\n]*|#\||#\\.|"(?:\\.|[^"\\])*"|[()\x27\x60"]|\n|[^\s();\x27\x60"#|]+|[#|]"##
            )
        };
        let Some(m) = pattern.find_at(src, offset) else {
            break;
        };
        offset = m.end();
        let text = m.as_str();
        let start = line;
        line += text.matches('\n').count();
        match text {
            "#|" => {
                comment += 1;
                continue;
            }
            "|#" if comment > 0 => {
                comment -= 1;
                continue;
            }
            _ if comment > 0 || text.starts_with(';') || text == "\n" => continue,
            "(" => stack.push(out.len()),
            ")" => {
                let Some(open) = stack.pop() else {
                    return Err(format!("unexpected ')' at line {line}"));
                };
                out[open].next = out.len() + 1;
            }
            "\"" => return Err(format!("unterminated string at line {line}")),
            _ => {}
        }
        out.push(Token {
            text,
            line: start,
            next: out.len() + 1,
        });
    }
    if comment > 0 || !stack.is_empty() {
        return Err(format!("unclosed Lisp form or comment at line {line}"));
    }
    Ok(out)
}

fn identifier(name: &str) -> &str {
    name.trim_matches('"').trim_start_matches(':')
}

fn components(t: &[Token], start: usize, end: usize, out: &mut Scan) {
    let mut modules = Vec::<(usize, &str)>::new();
    for i in start..end {
        while modules.last().is_some_and(|(next, _)| *next <= i) {
            modules.pop();
        }
        if t[i].text != "(" || t[i].next < i + 4 {
            continue;
        }
        let name = identifier(t[i + 2].text);
        if t[i + 1].text.eq_ignore_ascii_case(":module") {
            if modules.len() >= 64 {
                out.error = Some(format!(
                    "module nesting limit exceeded at line {}",
                    t[i].line
                ));
                return;
            }
            modules.push((t[i].next, name));
        } else if t[i + 1].text.eq_ignore_ascii_case(":file") {
            let mut path = modules.iter().map(|p| p.1).collect::<Vec<_>>();
            path.push(name);
            let mut path = path.join("/");
            if ![".lisp", ".lsp", ".cl"]
                .iter()
                .any(|ext| path.ends_with(ext))
            {
                path.push_str(".lisp")
            }
            out.imports.push((path, t[i].line));
        }
    }
}

pub(super) fn scan(src: &str, out: &mut Scan) {
    let t = match tokens(src) {
        Ok(t) => t,
        Err(e) => {
            out.error = Some(e);
            return;
        }
    };
    let mut package = "";
    let mut pos = 0;
    while pos < t.len() {
        let i = pos;
        pos = t[i].next;
        if matches!(t[i].text, "'" | "`") && pos < t.len() {
            pos = t[pos].next;
            continue;
        }
        if t[i].text != "(" || pos < i + 4 {
            continue;
        }
        let head = t[i + 1]
            .text
            .rsplit(':')
            .next()
            .unwrap()
            .to_ascii_lowercase();
        let mut n = i + 2;
        if t[n].text == "#" || t[n].text == "(" {
            n += 1
        }
        let raw = identifier(t[n].text);
        let kind = match head.as_str() {
            "in-package" => {
                package = raw;
                continue;
            }
            "defun" => "function",
            "defmacro" => "macro",
            "defgeneric" => "generic",
            "defmethod" => "method",
            "defclass" => "class",
            "defstruct" => "struct",
            "defpackage" => "package",
            "defsystem" => "system",
            _ => continue,
        };
        if raw.is_empty() || raw == ")" {
            out.error = Some(format!("missing {head} name at line {}", t[i].line));
            continue;
        }
        let mut name = if matches!(kind, "function" | "generic" | "method")
            && t[i + 2].text == "("
            && t[i + 2].next == i + 6
            && raw.eq_ignore_ascii_case("setf")
        {
            format!("setf {}", t[n + 1].text)
        } else {
            raw.to_owned()
        };
        if !package.is_empty() && !matches!(kind, "package" | "system") {
            name = format!("{package}.{name}");
        }
        let mut args = t[i + 2].next;
        if kind == "method" {
            while args < pos - 1 && t[args].text != "(" {
                args += 1
            }
        }
        let executable = matches!(kind, "function" | "method" | "macro" | "generic");
        if executable && (args >= pos - 1 || t[args].text != "(") {
            out.error = Some(format!(
                "missing lambda list for {head} at line {}",
                t[i].line
            ));
            continue;
        }
        let body = if executable { t[args].next } else { n + 1 };
        let signature = t[i + 1..body]
            .iter()
            .map(|t| t.text)
            .collect::<Vec<_>>()
            .join(" ");
        let caller = out.define(kind, &name, &signature, t[i].line);
        out.defs[caller].end = t[pos - 1].line;
        if kind == "system" {
            components(&t, body, pos - 1, out);
        } else if executable {
            let mut j = body;
            while j < pos - 1 {
                let op = t[j].text;
                if matches!(op, "'" | "`") {
                    j = t[j + 1].next;
                    continue;
                }
                if op == "(" {
                    let callee = t[j + 1].text;
                    if callee.eq_ignore_ascii_case("quote")
                        || callee.eq_ignore_ascii_case("function")
                    {
                        j = t[j].next;
                        continue;
                    }
                    if !matches!(callee, "(" | ")")
                        && !callee.starts_with([':', '"'])
                        && !callee.eq_ignore_ascii_case("setf")
                    {
                        out.call(caller, callee, t[j].line);
                    }
                }
                j += 1;
            }
        }
    }
}
