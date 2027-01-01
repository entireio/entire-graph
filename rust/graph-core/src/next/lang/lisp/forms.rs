//! Read top-level forms without evaluating reader macros. Each list token
//! carries the index just past its closing parenthesis, so skipping quoted
//! data, parameter lists and nested forms never needs recursive traversal.
use super::*;
#[path = "templates.rs"]
mod templates;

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

// A plain symbol token: not a list, quote, string, keyword or number.
fn symbol(text: &str) -> bool {
    !matches!(text, "(" | ")" | "'" | "`" | "#")
        && !text.starts_with(['"', ':'])
        && text.parse::<f64>().is_err()
}

// Calls in a top-level form come from the file, in the package IN-PACKAGE
// made current.
fn top_level(t: &[Token], start: usize, end: usize, package: &str, out: &mut Scan) {
    let first = out.references.len();
    calls(t, start, end, FILE, out, &[]);
    for r in &mut out.references[first..] {
        r.package = package.to_owned();
    }
}

// A group of global DEFUNs can close over FLET or LABELS helpers. Keep
// the helpers lexical and out of the file's global declaration table.
// Mixed executable bodies still take the ordinary top-level call path.
fn definition_group(t: &[Token], bindings: usize, end: usize) -> Option<Vec<String>> {
    if t[bindings].text != "(" || t[bindings].next >= end {
        return None;
    }
    let mut names = Vec::new();
    let mut i = bindings + 1;
    while i < t[bindings].next - 1 {
        if t[i].text != "(" || t[i].next < i + 4 || !symbol(t[i + 1].text) || t[i + 2].text != "(" {
            return None;
        }
        names.push(t[i + 1].text.to_lowercase());
        i = t[i].next;
    }
    i = t[bindings].next;
    while i < end {
        if t[i].text != "("
            || !matches!(
                t[i + 1].text.to_ascii_lowercase().as_str(),
                "defun" | "cl:defun"
            )
        {
            return None;
        }
        i = t[i].next;
    }
    Some(names)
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
    let mut templates = templates::Templates::default();
    // Forms before this token sit in the body of a top-level binding form,
    // whose local functions and macros the file scan does not track: they
    // give no calls from the file.
    let mut bound = 0;
    let mut group = (0, Vec::new());
    let mut pos = 0;
    while pos < t.len() {
        let i = pos;
        pos = t[i].next;
        if matches!(t[i].text, "'" | "`") && pos < t.len() {
            pos = t[pos].next;
            continue;
        }
        if t[i].text != "(" {
            continue;
        }
        let free = i >= bound;
        if pos < i + 4 {
            // A short form such as `(main)` is a call from the file.
            if free {
                top_level(&t, i, pos, package, out);
            }
            continue;
        }
        let head = t[i + 1]
            .text
            .rsplit(':')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        // Descend into executable top-level wrappers in source order.
        // The scan ignores closing tokens, so this needs no recursion.
        // Never visit the situation list, test, bindings or quoted data.
        match head.as_str() {
            "flet" | "labels"
                if matches!(
                    t[i + 1].text.to_ascii_lowercase().as_str(),
                    "flet" | "labels" | "cl:flet" | "cl:labels"
                ) =>
            {
                if let Some(names) = definition_group(&t, i + 2, pos - 1)
                    .filter(|_| crate::next::use_family("Common Lisp"))
                {
                    group = (pos, names);
                    pos = t[i + 2].next;
                    continue;
                }
            }
            "progn" | "locally" => {
                pos = i + 2;
                continue;
            }
            "eval-when" | "when" | "unless" | "if" | "let" | "let*" | "macrolet"
            | "symbol-macrolet" => {
                if matches!(
                    head.as_str(),
                    "let" | "let*" | "macrolet" | "symbol-macrolet"
                ) {
                    bound = bound.max(t[i].next);
                }
                let mut arg = i + 2;
                while arg < pos - 1 && matches!(t[arg].text, "'" | "`" | "#") {
                    arg += 1;
                }
                pos = t[arg].next;
                continue;
            }
            _ => {}
        }
        let mut n = i + 2;
        if t[n].text == "#" || t[n].text == "(" {
            n += 1
        }
        let raw = identifier(t[n].text);
        let kind = match head.as_str() {
            "in-package" => {
                package = raw;
                templates = templates::Templates::default();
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
            // A global's initial value runs when the file is loaded.
            "defvar" | "defparameter" | "defconstant" => {
                if free {
                    top_level(&t, i + 3, pos, package, out);
                }
                continue;
            }
            // Standard definitions the scanner does not declare hold slot,
            // type and declaration lists, which are data, not calls.
            "deftype"
            | "define-condition"
            | "defsetf"
            | "define-setf-expander"
            | "define-modify-macro"
            | "define-compiler-macro"
            | "define-method-combination"
            | "define-symbol-macro"
            | "declaim" => continue,
            // Another definer, a name then a list as in `(deftest name (...))`
            // or `(define-route name (...))`: its lists may be options rather
            // than calls. `(default-config *env*)` is an ordinary call.
            h if (h.starts_with("def") || h.starts_with("define-"))
                && symbol(t[i + 2].text)
                && t[i + 3].text == "(" =>
            {
                continue
            }
            _ => {
                // Any other top-level form runs when the file is loaded.
                if free {
                    top_level(&t, i, pos, package, out);
                }
                continue;
            }
        };
        if raw.is_empty() || raw == ")" {
            out.error = Some(format!("missing {head} name at line {}", t[i].line));
            continue;
        }
        let setter = matches!(kind, "function" | "generic" | "method")
            && t[i + 2].text == "("
            && t[i + 2].next == i + 6
            && raw.eq_ignore_ascii_case("setf");
        let raw = if setter { t[n + 1].text } else { raw };
        // An explicit package supersedes the active IN-PACKAGE. Use the
        // same owner/name split for calls, methods and declarations.
        let name = if matches!(kind, "package" | "system") {
            raw.to_owned()
        } else {
            let (owner, short) = raw
                .split_once(':')
                .map_or((package, raw), |(pkg, s)| (pkg, s.trim_start_matches(':')));
            let short = if setter {
                format!("setf {short}")
            } else {
                short.to_owned()
            };
            if owner.is_empty() {
                short
            } else {
                format!("{owner}.{short}")
            }
        };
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
            let shadowed: &[String] = if i < group.0 { &group.1 } else { &[] };
            calls(&t, body, pos - 1, caller, out, shadowed);
            if free && i >= group.0 && crate::next::use_family("Common Lisp") {
                templates.observe(&t, i, body, caller, out);
            }
        }
    }
}

// FUNCALL and APPLY invoke their first argument. A literal FUNCTION form
// (including its reader abbreviation) names a lexical function directly.
// Passing the same value to an arbitrary operator need not invoke it.
fn designator<'a>(args: &'a [Token<'_>]) -> Option<&'a Token<'a>> {
    match args {
        [prefix, quote, name, ..]
            if prefix.text == "#" && quote.text == "'" && symbol(name.text) =>
        {
            Some(name)
        }
        [open, op, name, close, ..]
            if open.text == "("
                && close.text == ")"
                && symbol(name.text)
                && (op.text.eq_ignore_ascii_case("function")
                    || op.text.eq_ignore_ascii_case("cl:function")) =>
        {
            Some(name)
        }
        _ => None,
    }
}

// List structure is syntax in binding forms and clause headers. Keep scanning
// initializers and bodies, but suppress the non-executable list heads. Token
// indexes let us do this in source order without recursive descent.
fn calls(
    t: &[Token],
    start: usize,
    end: usize,
    caller: usize,
    out: &mut Scan,
    shadowed: &[String],
) {
    let mut heads = HashSet::new();
    let mut data = HashSet::new();
    let mut locals: HashMap<_, _> = shadowed.iter().map(|name| (name.clone(), end)).collect();
    let mut activate = HashMap::<usize, Vec<(String, usize)>>::new();
    let mut i = start;
    while i < end {
        if let Some(names) = activate.remove(&i) {
            for (name, until) in names {
                let old = locals.entry(name).or_default();
                *old = (*old).max(until);
            }
        }
        if data.remove(&i) {
            i = t[i].next;
            continue;
        }
        // `#'name` designates the function `name`, as in
        // `(mapcar #'qb items)`: at the top level it is a reference from the
        // file. A quoted list and `#'(lambda ...)` stay data.
        if caller == FILE
            && t[i].text == "#"
            && t.get(i + 1).is_some_and(|q| q.text == "'")
            && t.get(i + 2).is_some_and(|n| symbol(n.text))
            && i + 2 < end
            // A local function (flet, labels) is not the global one.
            && !locals
                .get(&t[i + 2].text.to_lowercase())
                .is_some_and(|until| i < *until)
        {
            out.call(caller, t[i + 2].text, t[i + 2].line);
            i += 3;
            continue;
        }
        if matches!(t[i].text, "'" | "`") {
            i = t[i + 1].next;
            continue;
        }
        if t[i].text != "(" || heads.remove(&i) || t[i].next < i + 3 {
            i += 1;
            continue;
        }
        let op = t[i + 1].text;
        let key = op.to_lowercase();
        let arg = i + 2;
        let close = t[i].next - 1;
        let special = key.strip_prefix("cl:").unwrap_or(&key);
        match special {
            "declare" | "quote" | "function" => {
                i = t[i].next;
                continue;
            }
            "lambda"
            | "destructuring-bind"
            | "multiple-value-bind"
            | "with-slots"
            | "with-accessors" => {
                data.insert(arg);
            }
            "let" | "let*" | "do" | "do*" | "flet" | "labels" | "macrolet" | "symbol-macrolet"
                if t[arg].text == "(" =>
            {
                heads.insert(arg);
                let mut b = arg + 1;
                while b < t[arg].next - 1 {
                    if t[b].text == "(" {
                        heads.insert(b);
                        if matches!(special, "flet" | "labels" | "macrolet") && t[b].next >= b + 4 {
                            data.insert(b + 2);
                            let begin = if special == "labels" {
                                arg
                            } else {
                                t[arg].next
                            };
                            activate
                                .entry(begin)
                                .or_default()
                                .push((t[b + 1].text.to_lowercase(), close));
                        }
                    }
                    b = t[b].next;
                }
                if matches!(special, "do" | "do*") {
                    heads.insert(t[arg].next);
                }
            }
            "dolist"
            | "dotimes"
            | "with-open-file"
            | "with-open-stream"
            | "with-output-to-string"
            | "with-input-from-string" => {
                heads.insert(arg);
            }
            "cond" | "case" | "ecase" | "ccase" | "typecase" | "etypecase" | "ctypecase" => {
                let mut clause = if special == "cond" { arg } else { t[arg].next };
                while clause < close {
                    if t[clause].text == "(" {
                        heads.insert(clause);
                        if special != "cond" {
                            data.insert(clause + 1);
                        }
                    }
                    clause = t[clause].next;
                }
            }
            "setf" => {}
            _ if !matches!(op, "(" | ")")
                && !op.starts_with([':', '"'])
                && !locals.get(&key).is_some_and(|until| i < *until) =>
            {
                out.call(caller, op, t[i].line);
                // The standard sequence predicates take a function in the
                // first position. It is a possible call even when the
                // sequence is empty or evaluation may short circuit.
                if matches!(special, "funcall" | "apply")
                    || (matches!(special, "every" | "some" | "notany" | "notevery")
                        && crate::next::use_family("Common Lisp"))
                {
                    // File-scope #' symbols already produce references above.
                    if let Some(name) = designator(&t[arg..close]).filter(|name| {
                        !(caller == FILE && t[arg].text == "#")
                            && !locals
                                .get(&name.text.to_lowercase())
                                .is_some_and(|until| i < *until)
                    }) {
                        out.call(caller, name.text, name.line);
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_defun_group_keeps_helper_local_and_restores_global() {
        for op in ["flet", "cl:labels"] {
            let mut out = Scan::default();
            scan(
                &format!(
                    "(defun step (x) x)
({op} ((step (x) (private x)))
   (defun first-step (x) (step (prepare x)))
   (defun second-step (x) (funcall #'step x)))
(defun final-step (x) (step x))
'(flet () (defun data (x) x))"
                ),
                &mut out,
            );
            assert!(out.error.is_none());
            assert_eq!(out.defs.len(), 4);
            let seen: Vec<_> = out
                .references
                .iter()
                .filter(|r| matches!(r.name.as_str(), "step" | "prepare" | "private"))
                .map(|r| (r.name.as_str(), r.line))
                .collect();
            assert_eq!(seen, [("prepare", 3), ("step", 5)]);
        }
    }

    #[test]
    fn sequence_predicate_requires_a_literal_nonlocal_function() {
        let mut out = Scan::default();
        scan(
            "(defun validate (xs)
  (every #'valid xs)
  (cl:some (function good) xs)
  (labels ((local (x) x)) (every #'local xs))
  (flet ((every (fn x) x)) (every #'shadow xs))
  (other:every #'foreign xs)
  '(notany #'quoted xs)
  (list #'unused xs))",
            &mut out,
        );
        assert!(out.error.is_none());
        let seen: Vec<_> = out
            .references
            .iter()
            .filter(|r| {
                matches!(
                    r.name.as_str(),
                    "valid" | "good" | "local" | "shadow" | "foreign" | "quoted" | "unused"
                )
            })
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(seen, ["valid", "good"]);
    }

    #[test]
    fn literal_function_invocations_respect_lexical_bindings() {
        let mut out = Scan::default();
        scan(
            "(defun checkout (fn)
  (funcall #'subtotal)
  (cl:apply (function shipping) nil)
  (apply #'pkg:verify nil)
  (funcall fn)
  (list #'cancelled)
  '(apply #'cancelled nil)
  (labels ((cancelled () 1)) (funcall #'cancelled))
  (flet ((funcall (x) x)) (funcall #'cancelled)))",
            &mut out,
        );
        assert!(out.error.is_none());
        let seen: Vec<_> = out
            .references
            .iter()
            .filter(|r| {
                matches!(
                    r.name.as_str(),
                    "subtotal" | "shipping" | "pkg:verify" | "cancelled" | "fn"
                )
            })
            .map(|r| (r.name.as_str(), r.line))
            .collect();
        assert_eq!(seen, [("subtotal", 2), ("shipping", 3), ("pkg:verify", 4)]);
    }
}
