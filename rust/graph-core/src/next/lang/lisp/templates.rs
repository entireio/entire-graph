//! Do not evaluate macros. Recognize a small subset whose sole returned
//! quasiquote has a literal call head, or a LET initializer invoking one.
//! Stop at quoted data, computed heads, lexical scopes and redefinitions.
use super::*;

enum Binding {
    Function,
    Conversion(String),
    Wrapper(String),
    Unknown,
}

#[derive(Default)]
pub(super) struct Templates {
    names: HashMap<String, Binding>,
}

fn name(text: &str) -> Option<String> {
    (symbol(text) && !text.contains([':', ',', '|', '\\']) && text.is_ascii())
        .then(|| text.to_ascii_lowercase())
}

// A docstring and declarations are the only non-executable prefix.
fn expression(t: &[Token], mut at: usize, end: usize) -> Option<usize> {
    if at < end && t[at].text.starts_with('"') {
        at += 1;
    }
    while at < end && t[at].text == "(" && t[at + 1].text.eq_ignore_ascii_case("declare") {
        at = t[at].next;
    }
    (at < end).then_some(at)
}

fn template(t: &[Token], mut at: usize, mut end: usize) -> Option<Binding> {
    // The value of MULTIPLE-VALUE-BIND is the last form of its body.
    if t[at].text == "("
        && t[at].next == end
        && t[at + 1].text.eq_ignore_ascii_case("multiple-value-bind")
    {
        let vars = at + 2;
        if t[vars].text != "(" || t[vars].next >= end - 1 {
            return None;
        }
        at = t[t[vars].next].next;
        end -= 1;
    }
    if at + 2 >= end || t[at].text != "`" || t[at + 1].text != "(" || t[at + 1].next != end {
        return None;
    }
    let head = name(t[at + 2].text)?;
    let arg = at + 3;
    match head.as_str() {
        // (if (pred ,x) ,x (convert ,x)) contains one possible
        // direct conversion, even if the fast branch skips it.
        "if" => {
            let pass = t.get(arg)?.next;
            if t[arg].text != "("
                || t[arg].next != arg + 4
                || pass + 6 != end
                || !t[pass].text.starts_with(',')
                || t[arg + 2].text != t[pass].text
                || t[pass + 1].text != "("
                || t[pass + 1].next != end - 1
                || t[pass + 3].text != t[pass].text
            {
                return None;
            }
            Some(Binding::Conversion(name(t[pass + 2].text)?))
        }
        "let" | "let*" => {
            // The first binding initializer runs before any new binding.
            if arg + 5 >= end
                || t[arg].text != "("
                || t[arg + 1].text != "("
                || t[arg + 3].text != "("
                || t[arg + 3].next + 1 != t[arg + 1].next
            {
                return None;
            }
            Some(Binding::Wrapper(name(t[arg + 4].text)?))
        }
        _ => Some(Binding::Wrapper(head)),
    }
}

impl Templates {
    pub(super) fn observe(
        &mut self,
        t: &[Token],
        start: usize,
        body: usize,
        caller: usize,
        out: &mut Scan,
    ) {
        let kind = out.defs[caller].kind;
        let Some(id) = name(t[start + 2].text) else {
            return;
        };
        let end = t[start].next - 1;
        let expr = expression(t, body, end);
        let binding = match kind {
            "macro" => expr
                .and_then(|at| template(t, at, end))
                .unwrap_or(Binding::Unknown),
            "function" => Binding::Function,
            _ => Binding::Unknown,
        };
        self.names
            .entry(id)
            .and_modify(|old| *old = Binding::Unknown)
            .or_insert(binding);
        let Some(at) =
            expr.filter(|&at| kind == "function" && t[at].text == "(" && t[at].next == end)
        else {
            return;
        };
        let Some(first) = name(t[at + 1].text) else {
            return;
        };
        let mut op = first.as_str();
        // Bounded traversal also rules out cycles between wrappers.
        for _ in 0..8 {
            match self.names.get(op) {
                Some(Binding::Wrapper(next)) => op = next,
                Some(Binding::Conversion(target))
                    if matches!(self.names.get(target), Some(Binding::Function)) =>
                {
                    out.call(caller, target, t[at].line);
                    return;
                }
                _ => return,
            }
        }
    }
}

#[test]
fn common_lisp_conditional_template_requires_static_unshadowed_chain() {
    let mut scan_result = Scan::default();
    scan(
        "(defun parse-item (x) x)
(defmacro checked (x) `(if (valid ,x) ,x (parse-item ,x)))
(defmacro ready (v) `(let ((value (checked ,v))) value))
(defmacro indirect (v) `(ready ,v))
(defun normalize (x) (indirect x))
(defun skip (x) '(ready x))
(defun local (x) (flet ((parse-item (x) x)) (ready x)))
(defmacro choose (v f) `(,f ,v))
(defun computed (v) (choose v ready))
(defmacro checked (x) `(other ,x))
(defun ambiguous (x) (ready x))",
        &mut scan_result,
    );
    assert!(scan_result.error.is_none());
    let lines: Vec<_> = scan_result
        .references
        .iter()
        .filter(|r| r.name == "parse-item")
        .map(|r| r.line)
        .collect();
    assert_eq!(lines, [5]);
}
