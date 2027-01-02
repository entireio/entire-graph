//! MATLAB function files, class definitions and scripts. A hand-written
//! lexer and block parser: blocks open with a keyword and close with `end`
//! outside brackets, where `end` is an index instead.
//!
//! A call binds only where MATLAB's own lookup leaves one answer: a nested
//! or local function of the file, a function file under `private/`, a method
//! of the caller's own object, a package function or class, a static method
//! of a read class, or the one function or class file of that name in the
//! repository (a class name constructs it). A name the function assigns, a
//! command such as `hold on`, a builtin's name, a call in script code (which
//! shares the caller's workspace) and a call in a function that evaluates
//! text or imports names bind nothing.
use crate::model::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Ident,
    Number,
    Str,
    Punct,
    // A newline, `;` or `,` outside brackets ends a statement.
    End,
    // A word of a command's arguments, `hold on`: text, never code.
    Command,
}

#[derive(Clone, Copy, Debug)]
struct Token<'a> {
    kind: Kind,
    text: &'a str,
    line: usize,
    // Bracket depth before the token; `end` closes a block only at zero.
    depth: usize,
    space_before: bool,
    // The lexer saw a statement start here, where it decides command syntax.
    start: bool,
    // The innermost open bracket before the token is `[` or `{`, where a
    // blank parts elements.
    list: bool,
}

impl Token<'_> {
    fn is(&self, text: &str) -> bool {
        !matches!(self.kind, Kind::Str | Kind::Command) && self.text == text
    }
    fn ident(&self) -> bool {
        self.kind == Kind::Ident
    }
}

const KEYWORDS: &[&str] = &[
    "break",
    "case",
    "catch",
    "classdef",
    "continue",
    "else",
    "elseif",
    "end",
    "for",
    "function",
    "global",
    "if",
    "otherwise",
    "parfor",
    "persistent",
    "return",
    "spmd",
    "switch",
    "try",
    "while",
    "unwind_protect",
    "unwind_protect_cleanup",
];

// Blocks that close with `end`, apart from function and classdef.
const OPENERS: &[&str] = &[
    "if",
    "for",
    "parfor",
    "while",
    "switch",
    "try",
    "spmd",
    "unwind_protect",
];

fn closer(text: &str) -> bool {
    matches!(
        text,
        "end"
            | "endfunction"
            | "endif"
            | "endfor"
            | "endparfor"
            | "endwhile"
            | "endswitch"
            | "end_try_catch"
            | "endclassdef"
            | "endmethods"
            | "endproperties"
            | "endevents"
            | "endenumeration"
            | "endspmd"
            | "end_unwind_protect"
    )
}

// Whether a closer may close the block: `end` closes any, a named closer
// only its own kind.
fn closes(text: &str, block: Option<Block>) -> bool {
    match (text, block) {
        ("end", _) | (_, None) => true,
        ("endfunction", Some(Block::Function(_))) | ("endclassdef", Some(Block::Class(_))) => true,
        (
            "endmethods" | "endproperties" | "endevents" | "endenumeration",
            Some(Block::Members(_)),
        ) => true,
        (
            "endif" | "endfor" | "endparfor" | "endwhile" | "endswitch" | "end_try_catch"
            | "endspmd" | "end_unwind_protect",
            Some(Block::Other),
        ) => true,
        _ => false,
    }
}

// `arguments` alone on its line, or with attributes `arguments (Repeating)`,
// opens a block of argument declarations that closes with `end`.
fn arguments_block(ts: &[Token], i: usize) -> bool {
    ts[i].is("arguments")
        && (i == 0 || ts[i - 1].kind == Kind::End)
        && ts
            .get(i + 1)
            .is_none_or(|n| n.kind == Kind::End || (n.is("(") && n.space_before))
}

// The bytes of a name; any byte of a non-ASCII character counts.
fn name_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn keyword(text: &str) -> bool {
    KEYWORDS.contains(&text) || closer(text)
}

// The whole line after optional blanks is the block comment marker.
fn marker_line(rest: &str, marker: &str) -> bool {
    let line = rest.split('\n').next().unwrap_or("");
    line.trim() == marker
}

const OPERATORS: &[&str] = &[
    "==", "~=", "!=", "<=", ">=", "&&", "||", ".*", "./", ".\\", ".^", ".'",
];

// Whether the blanks at `i`, after the name that starts a statement, lead
// to command syntax: a word that is no operator followed by a blank.
// `x = 1`, `f (x)` and `a - b` are expressions, `hold on` and `a -b` are
// commands. None where a continuation follows the name: the reader cannot
// tell.
fn command_follows(src: &str, i: usize) -> Option<bool> {
    let b = src.as_bytes();
    let mut j = i;
    while b.get(j).is_some_and(|&c| c == b' ' || c == b'\t') {
        j += 1;
    }
    if b[j..].starts_with(b"...") {
        return None;
    }
    let Some(&c) = b.get(j).filter(|_| j > i) else {
        return Some(false);
    };
    if matches!(c, b'\r' | b'\n' | b';' | b',' | b'%' | b'#' | b'(' | b'=') {
        return Some(false);
    }
    if name_byte(c) || matches!(c, b'\'' | b'"' | b'[' | b'{' | b'@') {
        return Some(true);
    }
    let width = if src
        .get(j..j + 2)
        .is_some_and(|two| OPERATORS.contains(&two))
    {
        2
    } else {
        1
    };
    Some(
        !b.get(j + width)
            .is_none_or(|&n| matches!(n, b' ' | b'\t' | b'\r' | b'\n' | b';' | b',' | b'%' | b'#')),
    )
}

// Where a string that opens at `start` ends: after its closing quote, or at
// the end of the line; and whether it closed. A doubled quote stands for one
// quote; with `escapes`, a backslash also escapes the next character.
fn string_end(b: &[u8], start: usize, quote: u8, escapes: bool) -> (usize, bool) {
    let mut j = start + 1;
    while j < b.len() && b[j] != b'\n' {
        if escapes && b[j] == b'\\' && b.get(j + 1).is_some_and(|&n| n != b'\n') {
            j += 2;
            continue;
        }
        if b[j] == quote {
            if b.get(j + 1) == Some(&quote) {
                j += 2;
                continue;
            }
            return (j + 1, true);
        }
        j += 1;
    }
    (j.min(b.len()), false)
}

// The tokens, and the first doubt about how the file reads, if any: a string
// or block comment that does not close, a double-quoted string two dialects
// end apart, a shell escape, brackets that do not pair, a continuation at
// the end of the file or after a statement's first name, or a character no
// rule reads. One doubt leaves the whole file unbound.
fn lex(src: &str) -> (Vec<Token<'_>>, Option<&'static str>) {
    let b = src.as_bytes();
    let mut doubt: Option<&'static str> = None;
    let mut out: Vec<Token> = Vec::new();
    let (mut i, mut line, mut depth) = (0usize, 1usize, 0usize);
    let mut space = true;
    let mut line_start = true;
    // At the start of a statement, and within the possibly dotted name
    // that starts one.
    let mut at_start = true;
    let mut head = false;
    // Within the header of a condition or loop, `if (x) hold on`, where a
    // name after a value and a blank starts the statement it guards; and
    // after `catch`, whose identifier comes first.
    let mut header = false;
    let mut catch_name = false;
    // In a class file, the blocks open there, and within a block of
    // declarations. Sections open only directly inside `classdef`.
    let mut class = false;
    let mut nest = 0usize;
    // The open brackets, innermost last.
    let mut brackets: Vec<u8> = Vec::new();
    let mut declarations = false;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            if depth == 0 {
                out.push(Token {
                    kind: Kind::End,
                    text: "\n",
                    line,
                    depth,
                    space_before: space,
                    start: at_start,
                    list: false,
                });
                at_start = true;
                header = false;
                catch_name = false;
            }
            head = false;
            line += 1;
            i += 1;
            space = true;
            line_start = true;
            continue;
        }
        if c == b' ' || c == b'\t' || c == b'\r' {
            i += 1;
            space = true;
            continue;
        }
        // `%{` and `%}` alone on their lines delimit a nestable block comment.
        if line_start
            && (c == b'%' || c == b'#')
            && marker_line(&src[i..], &format!("{}{{", c as char))
        {
            let mut nest = 0usize;
            let mut j = i;
            loop {
                let end = src[j..].find('\n').map_or(b.len(), |k| j + k);
                let text = src[j..end].trim();
                if text == "%{" || text == "#{" {
                    nest += 1;
                } else if text == "%}" || text == "#}" {
                    nest -= 1;
                }
                if nest == 0 || end >= b.len() {
                    if nest != 0 {
                        doubt.get_or_insert("block comment does not close");
                    }
                    i = end;
                    break;
                }
                line += 1;
                j = end + 1;
            }
            continue;
        }
        line_start = false;
        // `!` opening a statement is a shell escape in one dialect and a
        // negation in the other: the reader cannot tell code from text.
        if at_start && c == b'!' && b.get(i + 1) != Some(&b'=') {
            doubt.get_or_insert("shell escape or negation cannot be told apart");
        }
        if c == b'%' || c == b'#' {
            i = src[i..].find('\n').map_or(b.len(), |k| i + k);
            continue;
        }
        // `...` continues the statement on the next line; the rest is a comment.
        if src[i..].starts_with("...") {
            let Some(k) = src[i..].find('\n') else {
                doubt.get_or_insert("continuation ends the file");
                i = b.len();
                continue;
            };
            i += k + 1;
            if b.get(i - 1) == Some(&b'\n') {
                line += 1;
            }
            space = true;
            continue;
        }
        let start = i;
        let prev = out.last();
        let after_dot = prev.is_some_and(|t| t.kind == Kind::Punct && t.text == ".");
        // A quote after a value is the transpose operator, also after a
        // blank outside `[]` and `{}`; inside them a blank parts elements,
        // so it opens a string. Command text, `disp 'hi'`, reads its own
        // quotes as strings.
        let in_list = brackets.last().is_some_and(|&c| c != b'(');
        let transpose = c == b'\''
            && (!space || !in_list)
            && prev.is_some_and(|t| {
                (t.kind == Kind::Ident && (!keyword(t.text) || (t.text == "end" && t.depth > 0)))
                    || matches!(t.kind, Kind::Number | Kind::Str)
                    || matches!(t.text, ")" | "]" | "}" | "'" | ".'")
            });
        let kind;
        if c == b'"' || (c == b'\'' && !transpose) {
            let closed;
            (i, closed) = string_end(b, i, c, false);
            if !closed {
                doubt.get_or_insert("string does not close on its line");
            }
            if c == b'"' && string_end(b, start, c, true).0 != i {
                doubt.get_or_insert(
                    "double-quoted string ends at different places as dialects read it",
                );
                i = src[start..].find('\n').map_or(b.len(), |k| start + k);
            }
            kind = Kind::Str;
        } else if name_start(c) {
            while i < b.len() && name_byte(b[i]) {
                i += 1;
            }
            kind = Kind::Ident;
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                if b[i] == b'.'
                    && b.get(i + 1)
                        .is_some_and(|n| matches!(n, b'*' | b'/' | b'\\' | b'^' | b'\'' | b'.'))
                {
                    break;
                }
                i += 1;
            }
            kind = Kind::Number;
        } else {
            if !b"()[]{};,=+-*/\\^'.:<>~!&|@?".contains(&c) {
                doubt.get_or_insert("character no rule reads");
            }
            i += if src
                .get(i..i + 2)
                .is_some_and(|two| OPERATORS.contains(&two))
            {
                2
            } else {
                src[i..].chars().next().map_or(1, char::len_utf8)
            };
            kind = if depth == 0 && matches!(c, b';' | b',') {
                Kind::End
            } else {
                Kind::Punct
            };
        }
        let text = &src[start..i];
        let before = depth;
        if header
            && kind == Kind::Ident
            && before == 0
            && space
            && !keyword(text)
            && prev.is_some_and(|t| {
                (t.kind == Kind::Ident && !keyword(t.text))
                    || matches!(t.kind, Kind::Number | Kind::Str)
                    || matches!(t.text, ")" | "]" | "}" | "'" | ".'")
            })
        {
            header = false;
            at_start = true;
        }
        if kind == Kind::End {
            header = false;
            catch_name = false;
        }
        let list = brackets.last().is_some_and(|&c| c != b'(');
        match text {
            "(" | "[" | "{" => {
                depth += 1;
                brackets.push(text.as_bytes()[0]);
            }
            // A closer of another kind, `helper(1]`, leaves the file
            // unbalanced: the reader cannot tell where the group ends.
            ")" | "]" | "}" => {
                let opener = match text {
                    ")" => b'(',
                    "]" => b'[',
                    _ => b'{',
                };
                if brackets.pop() != Some(opener) {
                    doubt.get_or_insert("closing bracket does not match an opening one");
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        out.push(Token {
            kind,
            text,
            line,
            depth: before,
            space_before: space,
            start: at_start,
            list,
        });
        // Declaration blocks hold `name type {validators} = value`, never
        // commands: their values may span lines inside brackets.
        if kind == Kind::Ident && before == 0 && at_start && !after_dot {
            let section = class && nest == 1;
            if closer(text) {
                declarations = false;
                nest = nest.saturating_sub(1);
            } else if text == "classdef" {
                class = true;
                nest += 1;
            } else if text == "methods" && section || text == "function" || OPENERS.contains(&text)
            {
                nest += 1;
            } else if (section && matches!(text, "properties" | "events" | "enumeration"))
                || text == "arguments"
            {
                let mut j = i;
                while b.get(j).is_some_and(|&c| c == b' ' || c == b'\t') {
                    j += 1;
                }
                let paren = b.get(j) == Some(&b'(') && (j > i || text != "arguments");
                // Attributes may follow on the next line: `properties ...`.
                let opens = paren
                    || b[j..].starts_with(b"...")
                    || b.get(j)
                        .is_none_or(|&c| matches!(c, b'\r' | b'\n' | b';' | b',' | b'%' | b'#'));
                declarations |= opens;
                nest += usize::from(opens);
            }
        }
        let named = kind == Kind::Ident
            && before == 0
            && !declarations
            && ((at_start && !keyword(text)) || (head && after_dot && !space));
        if at_start && kind == Kind::Ident && before == 0 && !after_dot {
            header |= matches!(
                text,
                "if" | "elseif" | "while" | "switch" | "case" | "for" | "parfor"
            );
        }
        // The token after `catch`'s identifier on its line starts a statement.
        let caught = catch_name && kind == Kind::Ident;
        catch_name = at_start && kind == Kind::Ident && text == "catch";
        // A statement can follow these on their line: `else hold on`.
        at_start = kind == Kind::End
            || caught
            || (at_start
                && kind == Kind::Ident
                && matches!(
                    text,
                    "else" | "try" | "otherwise" | "unwind_protect_cleanup"
                ));
        space = false;
        // The name goes on through `.name` without blanks: `pkg.setup on`.
        let dotted = b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(|&n| name_start(n));
        head = if kind == Kind::Punct && text == "." {
            head
        } else {
            named && dotted
        };
        let command = if named && !dotted {
            command_follows(src, i)
        } else {
            Some(false)
        };
        if command.is_none() {
            doubt.get_or_insert(
                "continuation after a statement's first name hides whether it is a command",
            );
        }
        if command == Some(true) {
            head = false;
            // The words up to the end of the statement: blanks part them,
            // quotes and brackets group them, and `;`, `,` or a comment
            // ends them.
            loop {
                while b.get(i).is_some_and(|&c| matches!(c, b' ' | b'\t' | b'\r')) {
                    i += 1;
                }
                if b.get(i)
                    .is_none_or(|&c| matches!(c, b'\n' | b';' | b',' | b'%' | b'#'))
                {
                    break;
                }
                let word = i;
                let mut nest = 0usize;
                while let Some(&c) = b.get(i) {
                    if matches!(c, b'\n' | b'%' | b'#')
                        || (nest == 0 && matches!(c, b' ' | b'\t' | b'\r' | b';' | b','))
                    {
                        break;
                    }
                    match c {
                        b'(' | b'[' | b'{' => nest += 1,
                        b')' | b']' | b'}' => nest = nest.saturating_sub(1),
                        _ => {}
                    }
                    let open = i;
                    let unsure = if c == b'\'' || c == b'"' {
                        let closed;
                        (i, closed) = string_end(b, open, c, false);
                        !closed || (c == b'"' && string_end(b, open, c, true).0 != i)
                    } else {
                        i += 1;
                        b[open..].starts_with(b"...")
                    };
                    // A quote two dialects end apart, or a continuation in
                    // command text: the reader cannot tell where it ends.
                    if unsure {
                        doubt.get_or_insert("string or continuation in command text ends where the reader cannot tell");
                        i = src[open..].find('\n').map_or(b.len(), |k| open + k);
                    }
                }
                out.push(Token {
                    kind: Kind::Command,
                    text: &src[word..i],
                    line,
                    depth: 0,
                    space_before: true,
                    start: false,
                    list: false,
                });
            }
        }
    }
    if !brackets.is_empty() {
        doubt.get_or_insert("opening bracket does not close");
    }
    (out, doubt)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DefKind {
    Script,
    Function,
    Method { static_: bool },
    Class,
    Property,
}

#[derive(Debug)]
pub(crate) struct Def {
    pub kind: DefKind,
    // Qualified by its class and enclosing functions, dot-separated.
    pub name: String,
    // The last name of the header, `Value` of `get.Value`, and whether the
    // header names a property accessor `get.Value` or `set.Value`.
    pub last: String,
    pub accessor: bool,
    pub signature: String,
    pub start: usize,
    pub end: usize,
    // The enclosing function, for a nested function; the class, for a
    // method or property.
    pub parent: Option<usize>,
    pub params: Vec<String>,
    pub outputs: Vec<String>,
    // A method signature in a methods block, without a body.
    pub bodyless: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Reference {
    pub caller: usize,
    // The name as written, with its dotted qualifiers.
    pub path: Vec<String>,
    pub line: usize,
    // The first argument when it is a plain name, as in `f(obj, x)`.
    pub first_arg: Option<String>,
    // Whether that argument is the only one, `f(obj)`.
    pub sole_arg: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Scan {
    pub defs: Vec<Def>,
    pub references: Vec<Reference>,
    // Reference slots and literal argument counts awaiting project lookup.
    literal_handles: Vec<(usize, usize)>,
    // The caller and name of each command-form statement, `setup arg`.
    pub commands: Vec<(usize, String)>,
    // Parents of the class as written, dotted names split.
    pub parents: Vec<(Vec<String>, usize)>,
    // Names each function assigns, its parameters and outputs.
    assigned: HashMap<usize, HashSet<String>>,
    // Names a function assigns as a whole, `x = ...`, not `x.f = ...`.
    assigned_whole: HashSet<(usize, String)>,
    // Per definition, its outermost enclosing function, which owns the
    // workspace; and per such function, the names assigned anywhere in it.
    roots: Vec<usize>,
    variables: HashMap<usize, HashSet<String>>,
    // Functions that evaluate text, load into their workspace or import
    // names: any name in them may be a variable or an imported function.
    opaque: HashSet<usize>,
    // The diagnostic code and detail of a file the reader cannot follow.
    pub error: Option<(&'static str, String)>,
    // The reader cannot tell where blocks or strings end: blocks that do
    // not balance, or a string two dialects end at different places. The
    // declarations stay; no call in the file binds and its methods answer
    // no lookup.
    pub uncertain: bool,
    // Built once by `finish`: functions by their parent and name, the first
    // definition of each qualified name, and each method's object parameter.
    children: HashMap<(Option<usize>, String), usize>,
    by_name: HashMap<String, usize>,
    objects: Vec<Option<String>>,
    // The primary function's object parameter, for a file a class folder
    // holds as one of its class's methods.
    primary_object: Option<String>,
}

impl DefKind {
    // The kind its symbol records.
    fn record_kind(self) -> &'static str {
        match self {
            DefKind::Script => "script",
            DefKind::Function => "function",
            DefKind::Method { .. } => "method",
            DefKind::Class => "class",
            DefKind::Property => "property",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Function(usize),
    Class(usize),
    Members(Section),
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Properties,
    Methods { static_: bool },
    Other,
}

// Names that load or evaluate into the caller's workspace.
fn opaque_name(name: &str) -> bool {
    matches!(
        name,
        "eval" | "evalin" | "evalc" | "assignin" | "load" | "import" | "feval" | "run"
    )
}

impl Scan {
    fn function_root(&self, mut idx: usize) -> usize {
        while let Some(p) = self.defs[idx].parent {
            if !matches!(
                self.defs[p].kind,
                DefKind::Function | DefKind::Method { .. }
            ) {
                break;
            }
            idx = p;
        }
        idx
    }

    // Nested functions share their parent's workspace, so a name any of
    // them assigns is a variable in all of them.
    pub(crate) fn is_variable(&self, caller: usize, name: &str) -> bool {
        self.variables
            .get(&self.roots[caller])
            .is_some_and(|names| names.contains(name))
    }

    pub(crate) fn is_opaque(&self, caller: usize) -> bool {
        self.opaque.contains(&self.roots[caller])
    }

    fn finish(&mut self) {
        self.uncertain |= self.error.is_some();
        self.roots = (0..self.defs.len())
            .map(|i| self.function_root(i))
            .collect();
        for (func, names) in std::mem::take(&mut self.assigned) {
            let root = self.roots[func];
            self.variables.entry(root).or_default().extend(names);
        }
        self.opaque = self.opaque.iter().map(|&f| self.roots[f]).collect();
        for (i, d) in self.defs.iter().enumerate() {
            self.by_name.entry(d.name.clone()).or_insert(i);
            if matches!(d.kind, DefKind::Function | DefKind::Method { .. }) {
                let name = match d.parent {
                    Some(_) => d.last.as_str(),
                    None => d.name.as_str(),
                };
                self.children
                    .entry((d.parent, name.to_owned()))
                    .or_insert(i);
            }
        }
        // Per workspace, the names assigned whole, and how many of its
        // definitions take each name as a parameter or output.
        let mut whole: HashSet<(usize, &str)> = HashSet::new();
        for (f, name) in &self.assigned_whole {
            whole.insert((self.roots[*f], name.as_str()));
        }
        let mut declared: HashMap<(usize, &str), usize> = HashMap::new();
        for (i, d) in self.defs.iter().enumerate() {
            let names: HashSet<&str> = d
                .params
                .iter()
                .chain(&d.outputs)
                .map(String::as_str)
                .collect();
            for name in names {
                *declared.entry((self.roots[i], name)).or_default() += 1;
            }
        }
        self.objects = (0..self.defs.len())
            .map(|i| self.object(i, &whole, &declared))
            .collect();
        self.primary_object = self
            .defs
            .first()
            .filter(|d| d.kind == DefKind::Function && d.parent.is_none())
            .and_then(|_| self.object_param(0, &whole, &declared));
    }

    // The object parameter of a non-static method, when the method never
    // assigns the whole name, so it keeps the method's class.
    fn object(
        &self,
        idx: usize,
        whole: &HashSet<(usize, &str)>,
        declared: &HashMap<(usize, &str), usize>,
    ) -> Option<String> {
        let def = &self.defs[idx];
        let DefKind::Method { static_: false } = def.kind else {
            return None;
        };
        let class = self.class_of(idx)?;
        // A constructor's first parameter is an argument, not the object.
        if def.last == self.defs[class].name {
            return None;
        }
        self.object_param(idx, whole, declared)
    }

    // A definition's first parameter, when its workspace never assigns the
    // whole name.
    fn object_param(
        &self,
        idx: usize,
        whole: &HashSet<(usize, &str)>,
        declared: &HashMap<(usize, &str), usize>,
    ) -> Option<String> {
        let def = &self.defs[idx];
        let name = def.params.first()?;
        let root = self.roots[idx];
        let own = usize::from(def.params.contains(name) || def.outputs.contains(name));
        // Another definition of the workspace that declares the name has its own.
        let reassigned = whole.contains(&(root, name.as_str()))
            || declared.get(&(root, name.as_str())).copied().unwrap_or(0) > own;
        (!reassigned && name != "~").then(|| name.clone())
    }

    // The class a method belongs to.
    pub(crate) fn class_of(&self, mut idx: usize) -> Option<usize> {
        while let Some(p) = self.defs[idx].parent {
            if self.defs[p].kind == DefKind::Class {
                return Some(p);
            }
            idx = p;
        }
        None
    }

    // The object parameter of the method that holds `caller`. A nested
    // function reads the method's object from the shared workspace.
    pub(crate) fn self_param(&self, caller: usize) -> Option<&str> {
        let mut idx = caller;
        while let Some(p) = self.defs[idx].parent {
            if self.defs[p].kind == DefKind::Class {
                break;
            }
            idx = p;
        }
        self.objects[idx].as_deref()
    }

    // The function directly inside `parent` with that name.
    pub(crate) fn child(&self, parent: Option<usize>, name: &str) -> Option<usize> {
        self.children.get(&(parent, name.to_owned())).copied()
    }
}

// Whole-name assignments, kept apart from field and index assignments.
impl Scan {
    fn assign(&mut self, func: usize, name: &str, whole: bool) {
        self.assigned
            .entry(func)
            .or_default()
            .insert(name.to_owned());
        if whole {
            self.assigned_whole.insert((func, name.to_owned()));
        }
    }
}

// The deepest block nesting the reader follows.
const NESTING: usize = 128;

// The most classes defining one method name that an override check reads.
const DEFINERS: usize = 256;

pub(crate) fn scan(src: &str) -> Scan {
    let src = src.trim_start_matches('\u{feff}');
    let (ts, doubt) = lex(src);
    let mut out = Scan {
        error: doubt.map(|why| {
            (
                "E_PARSE_ERROR",
                format!("MATLAB reader is unsure how the file reads: {why}; no call in the file is bound"),
            )
        }),
        ..Default::default()
    };
    let last_line = ts
        .iter()
        .rev()
        .find(|t| t.kind != Kind::End)
        .map_or(0, |t| t.line);
    // A file of comments and blank lines declares nothing.
    let Some(first) = ts.iter().position(|t| t.kind != Kind::End) else {
        out.finish();
        return out;
    };
    let classdef = ts[first].is("classdef");
    let function_file = ts[first].is("function");
    // Outside a class, either every function of the file closes with `end`
    // or none does. Count the closers to tell which.
    let mut terminated = true;
    if !classdef {
        let (mut opens, mut functions, mut ends) = (0usize, 0usize, 0usize);
        for (i, t) in ts.iter().enumerate() {
            if !t.ident() || t.depth != 0 || (i > 0 && ts[i - 1].is(".")) {
                continue;
            }
            if t.is("function") {
                // `help function` names the word as text.
                if i == 0 || ts[i - 1].kind == Kind::End {
                    functions += 1;
                }
            } else if OPENERS.contains(&t.text) || arguments_block(&ts, i) {
                opens += 1;
            } else if closer(t.text) {
                ends += 1;
            }
        }
        if ends == opens + functions {
            terminated = true;
        } else if ends == opens {
            terminated = false;
        } else {
            out.error.get_or_insert_with(|| {
                (
                    "E_PARSE_ERROR",
                    format!("MATLAB blocks do not balance: {opens} block openers and {functions} functions for {ends} closing ends"),
                )
            });
            terminated = false;
        }
    }
    let mut stack: Vec<Block> = Vec::new();
    let mut script = None;
    if !classdef && !function_file {
        script = Some(out.defs.len());
        out.defs.push(Def {
            kind: DefKind::Script,
            name: String::new(),
            signature: String::new(),
            // A script runs as a whole, leading comments included.
            start: 1,
            end: last_line,
            parent: None,
            params: Vec::new(),
            outputs: Vec::new(),
            bodyless: false,
            last: String::new(),
            accessor: false,
        });
    }
    let current_function = |stack: &[Block]| {
        stack.iter().rev().find_map(|b| match b {
            Block::Function(i) => Some(*i),
            _ => None,
        })
    };
    let mut i = 0;
    let mut statement_start = true;
    while i < ts.len() {
        // Deeper blocks are not read: names and bodies of nested functions
        // grow with each level.
        if stack.len() > NESTING {
            out.error.get_or_insert_with(|| {
                (
                    "E_PARSE_DEPTH_EXCEEDED",
                    format!("MATLAB blocks nest deeper than {NESTING} levels at line {}; deeper declarations were not read", ts[i].line),
                )
            });
            break;
        }
        let t = ts[i];
        if t.kind == Kind::End {
            statement_start = true;
            i += 1;
            continue;
        }
        // Statements start where the lexer says; where only this pass would
        // see one, `function f(x) hold on`, it cannot tell a command.
        let unseen = statement_start && !t.start;
        let at_start = statement_start || t.start;
        statement_start = false;
        let after_dot = i > 0 && ts[i - 1].is(".");
        if t.ident() && t.depth == 0 && !after_dot {
            if t.is("function") && at_start {
                // An unterminated function ends where the next one starts;
                // a block still open there leaves the structure unknown.
                if !terminated {
                    let close = ts[..i]
                        .iter()
                        .rev()
                        .find(|t| t.kind != Kind::End)
                        .map_or(t.line, |t| t.line);
                    while let Some(b) = stack.pop() {
                        match b {
                            Block::Function(f) => out.defs[f].end = close,
                            _ => {
                                out.error.get_or_insert_with(|| {
                                    (
                                        "E_PARSE_ERROR",
                                        format!("block open at function on line {}", t.line),
                                    )
                                });
                            }
                        }
                    }
                }
                let (def, next) = function_header(&ts, i, i + 1, &stack, &out);
                let idx = out.defs.len();
                // Parameters, outputs and the argument counts are the
                // function's variables, never call targets.
                for name in def.params.iter().chain(&def.outputs) {
                    if name != "~" {
                        out.assign(idx, name, false);
                    }
                }
                for name in ["nargin", "nargout"] {
                    out.assign(idx, name, false);
                }
                out.defs.push(def);
                stack.push(Block::Function(idx));
                i = next;
                statement_start = true;
                continue;
            }
            if t.is("classdef") && at_start && stack.is_empty() {
                let (def, parents, next) = class_header(&ts, i);
                out.parents = parents;
                stack.push(Block::Class(out.defs.len()));
                out.defs.push(def);
                i = next;
                statement_start = true;
                continue;
            }
            if let (true, Some(Block::Class(_))) = (at_start, stack.last()) {
                let section = match t.text {
                    "properties" => Some(Section::Properties),
                    "methods" => Some(Section::Methods {
                        static_: attribute(&ts, i + 1, "Static"),
                    }),
                    "events" | "enumeration" => Some(Section::Other),
                    _ => None,
                };
                if let Some(section) = section {
                    stack.push(Block::Members(section));
                    i = skip_statement(&ts, i + 1);
                    statement_start = true;
                    continue;
                }
            }
            if closer(t.text) {
                let block = stack.pop();
                if !closes(t.text, block) {
                    out.error.get_or_insert_with(|| {
                        (
                            "E_PARSE_ERROR",
                            format!("{} at line {} closes another kind of block", t.text, t.line),
                        )
                    });
                }
                match block {
                    Some(Block::Function(f)) => out.defs[f].end = t.line,
                    Some(Block::Class(c)) => out.defs[c].end = t.line,
                    Some(_) => {}
                    None => {
                        out.error.get_or_insert_with(|| {
                            ("E_PARSE_ERROR", format!("unmatched end at line {}", t.line))
                        });
                    }
                }
                i += 1;
                continue;
            }
            // Argument declarations name types and validators, never calls.
            if at_start && arguments_block(&ts, i) {
                stack.push(Block::Members(Section::Other));
                i = skip_statement(&ts, i + 1);
                statement_start = true;
                continue;
            }
            if OPENERS.contains(&t.text) {
                stack.push(Block::Other);
            }
            // A statement can follow these on the same line: `else x = 1;`.
            // `do` opens a loop only alone on its line; elsewhere it is a name.
            let alone = ts.get(i + 1).is_none_or(|n| n.kind == Kind::End);
            if matches!(
                t.text,
                "else" | "try" | "otherwise" | "unwind_protect_cleanup"
            ) || (t.text == "do" && alone)
            {
                statement_start = true;
                i += 1;
                continue;
            }
        }
        // Inside a properties block each statement names one property;
        // other member blocks hold signatures or values, never calls.
        if let Some(Block::Members(section)) = stack.last().copied() {
            // `[a, b] = name(obj, x)` declares a method defined elsewhere:
            // abstract, or in its own file of the class folder.
            if at_start && (t.ident() || t.is("[")) && matches!(section, Section::Methods { .. }) {
                let (mut def, _) = function_header(&ts, i, i, &stack, &out);
                if !def.name.is_empty() {
                    def.bodyless = true;
                    def.end = statement_end_line(&ts, i);
                    out.defs.push(def);
                }
            }
            if at_start && t.ident() && section == Section::Properties {
                let class = stack.iter().rev().find_map(|b| match b {
                    Block::Class(c) => Some(*c),
                    _ => None,
                });
                if let Some(class) = class {
                    let name = format!("{}.{}", out.defs[class].name, t.text);
                    out.defs.push(Def {
                        kind: DefKind::Property,
                        name,
                        last: t.text.to_owned(),
                        accessor: false,
                        signature: statement_text(&ts, i),
                        start: t.line,
                        end: statement_end_line(&ts, i),
                        parent: Some(class),
                        params: Vec::new(),
                        outputs: Vec::new(),
                        bodyless: false,
                    });
                }
            }
            i = skip_statement(&ts, i);
            statement_start = true;
            continue;
        }
        let Some(func) = current_function(&stack).or(script) else {
            i += 1;
            continue;
        };
        // A statement the lexer did not see start, after a header's `)` or
        // an `else` within a line: it cannot tell a command, so nothing binds.
        if unseen && t.ident() && !keyword(t.text) {
            i = skip_statement(&ts, i);
            continue;
        }
        if at_start && t.ident() && !keyword(t.text) {
            i = statement(&ts, i, func, &mut out);
            statement_start = i < ts.len() && ts[i].kind == Kind::End;
            continue;
        }
        if at_start && (t.is("global") || t.is("persistent")) {
            let end = skip_statement(&ts, i + 1);
            for n in ts[i + 1..end].iter().filter(|t| t.ident()) {
                out.assign(func, n.text, true);
            }
            i = end;
            continue;
        }
        if t.is("for") || t.is("parfor") {
            if let Some(n) = ts.get(i + 1).filter(|n| n.ident()) {
                out.assign(func, n.text, true);
            } else if let (Some(p), Some(n)) = (ts.get(i + 1), ts.get(i + 2)) {
                if p.is("(") && n.ident() {
                    out.assign(func, n.text, true);
                }
            }
        }
        if t.is("catch") {
            if let Some(n) = ts.get(i + 1).filter(|n| n.ident() && n.line == t.line) {
                out.assign(func, n.text, true);
                i += 2;
                continue;
            }
        }
        // A condition, `if any(cellfun(@(x) x(1), xs))` or
        // `if ok(Flag=true)`, is an expression like any other: the one
        // walk reads its anonymous parameters and options.
        if (t.ident() && !keyword(t.text) && !after_dot)
            || (t.is("@") && ts.get(i + 1).is_some_and(|p| p.is("(")))
        {
            // The condition ends at the statement's end or at a keyword
            // that starts another, `if x else hold on`: one forward scan,
            // and the walk resumes there.
            let mut end = i + 1;
            while end < ts.len()
                && ts[end].kind != Kind::End
                && !ts[end].start
                && !(ts[end].ident()
                    && ts[end].depth == 0
                    && keyword(ts[end].text)
                    && !ts[end - 1].is("."))
            {
                end += 1;
            }
            i = expression(&ts, i, end, func, &mut out);
            continue;
        }
        if t.is("[") && at_start {
            i = statement(&ts, i, func, &mut out);
            continue;
        }
        i += 1;
    }
    // An unterminated function, or one the file left open, ends at the end.
    for b in stack {
        if let Block::Function(f) | Block::Class(f) = b {
            out.defs[f].end = last_line;
            if terminated && out.error.is_none() {
                out.error = Some((
                    "E_PARSE_ERROR",
                    format!("{} is not closed by end", out.defs[f].name),
                ));
            }
        }
    }
    out.finish();
    out
}

fn skip_statement(ts: &[Token], mut i: usize) -> usize {
    while i < ts.len() && ts[i].kind != Kind::End {
        i += 1;
    }
    i
}

// The line of the last token of the statement at `i`: a declaration whose
// value or signature spans lines ends there.
fn statement_end_line(ts: &[Token], i: usize) -> usize {
    let end = skip_statement(ts, i);
    ts[i..end].last().map_or(ts[i].line, |t| t.line)
}

fn statement_text(ts: &[Token], i: usize) -> String {
    render(&ts[i..skip_statement(ts, i)])
}

// Tokens as written, a blank where the source had one.
fn render(ts: &[Token]) -> String {
    let mut out = String::new();
    for t in ts {
        if t.space_before && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(t.text);
    }
    out
}

// Whether a member block's attribute list `(Static)` or `(Static = true)`
// sets the attribute.
fn attribute(ts: &[Token], i: usize, name: &str) -> bool {
    if !ts.get(i).is_some_and(|t| t.is("(")) {
        return false;
    }
    let end = skip_statement(ts, i);
    ts[i..end].iter().enumerate().any(|(k, t)| {
        t.is(name)
            && match ts.get(i + k + 1) {
                Some(n) if n.is("=") => ts.get(i + k + 2).is_some_and(|v| v.is("true")),
                _ => true,
            }
    })
}

// A function header whose tokens start at `from`; `at` is the `function`
// keyword, or `from` itself for a signature in a methods block.
fn function_header(
    ts: &[Token],
    at: usize,
    from: usize,
    stack: &[Block],
    out: &Scan,
) -> (Def, usize) {
    let end = skip_statement(ts, from);
    let header = &ts[from..end];
    let mut outputs = Vec::new();
    let mut k = 0;
    // `[a, b] = name(...)` or `a = name(...)`.
    if let Some(eq) = header.iter().position(|t| t.is("=") && t.depth == 0) {
        for t in &header[..eq] {
            if t.ident() || t.is("~") {
                outputs.push(t.text.to_owned());
            }
        }
        k = eq + 1;
    }
    // `name`, or `get.Name` and `set.Name` in a class; any other header
    // names nothing.
    let mut parts = Vec::new();
    let mut dot = true;
    while let Some(t) = header.get(k) {
        if t.ident() && dot {
            parts.push(t.text);
            dot = false;
        } else if t.is(".") && !dot {
            dot = true;
        } else {
            break;
        }
        k += 1;
    }
    let mut params = Vec::new();
    let mut next = from + k;
    if header.get(k).is_some_and(|t| t.is("(")) {
        let mut j = k + 1;
        while let Some(t) = header.get(j) {
            if t.is(")") && t.depth == 1 {
                break;
            }
            if (t.ident() || t.is("~")) && t.depth == 1 {
                params.push(t.text.to_owned());
            }
            j += 1;
        }
        next = from + 1 + j;
    }
    // A header may share its line with the body: `function y = f(x), y = x;`.
    let next = next.min(end);
    let signature = render(ts.get(at..next.max(at)).unwrap_or_default());
    let parent = stack.iter().rev().find_map(|b| match b {
        Block::Function(f) => Some((*f, false)),
        Block::Class(c) => Some((*c, true)),
        _ => None,
    });
    let section = stack.iter().rev().find_map(|b| match b {
        Block::Members(s) => Some(*s),
        _ => None,
    });
    let in_class = parent.is_some_and(|p| p.1);
    let valid = !dot
        && match parts.as_slice() {
            [_] => true,
            ["get" | "set", _] => in_class,
            _ => false,
        };
    let name = if valid {
        parts.join(".")
    } else {
        String::new()
    };
    let within = |p: usize| {
        if name.is_empty() || out.defs[p].name.is_empty() {
            String::new()
        } else {
            format!("{}.{name}", out.defs[p].name)
        }
    };
    let (kind, qualified) = match parent {
        Some((p, true)) => (
            DefKind::Method {
                static_: matches!(section, Some(Section::Methods { static_: true })),
            },
            within(p),
        ),
        Some((p, false)) => (DefKind::Function, within(p)),
        None => (DefKind::Function, name.clone()),
    };
    let line = ts[at].line;
    (
        Def {
            kind,
            name: qualified,
            last: if valid {
                parts.last().map_or(String::new(), |p| (*p).to_owned())
            } else {
                String::new()
            },
            accessor: valid && parts.len() == 2,
            signature,
            start: line,
            end: line,
            parent: parent.map(|p| p.0),
            params,
            outputs,
            bodyless: false,
        },
        next,
    )
}

fn class_header(ts: &[Token], at: usize) -> (Def, Vec<(Vec<String>, usize)>, usize) {
    let end = skip_statement(ts, at + 1);
    let mut k = at + 1;
    // Class attributes: `classdef (Sealed) Name`.
    if ts.get(k).is_some_and(|t| t.is("(")) {
        while k < end && !(ts[k].is(")") && ts[k].depth == 1) {
            k += 1;
        }
        k = (k + 1).min(end);
    }
    let name = ts.get(k).filter(|t| t.ident()).map_or("", |t| t.text);
    let mut parents = Vec::new();
    if ts.get(k + 1).is_some_and(|t| t.is("<")) {
        let mut path = Vec::new();
        let mut line = ts[k + 1].line;
        for t in ts.get(k + 2..end).unwrap_or_default() {
            if t.ident() {
                if path.is_empty() {
                    line = t.line;
                }
                path.push(t.text.to_owned());
            } else if t.is("&") {
                parents.push((std::mem::take(&mut path), line));
            } else if !t.is(".") {
                break;
            }
        }
        if !path.is_empty() {
            parents.push((path, line));
        }
        // A parent listed again adds nothing: each is read once.
        let mut seen = HashSet::new();
        parents.retain(|(path, _)| seen.insert(path.clone()));
    }
    let line = ts[at].line;
    (
        Def {
            kind: DefKind::Class,
            name: name.to_owned(),
            last: name.to_owned(),
            accessor: false,
            signature: statement_text(ts, at),
            start: line,
            end: line,
            parent: None,
            params: Vec::new(),
            outputs: Vec::new(),
            bodyless: false,
        },
        parents,
        end,
    )
}

// The token after a name's arguments and selectors, `x(1).f{2}`.
fn postfix_end(ts: &[Token], mut i: usize) -> usize {
    loop {
        match ts.get(i) {
            Some(t) if t.is("(") || t.is("{") => {
                let depth = t.depth;
                i += 1;
                // Any closer of the group ends it, so a wrong one costs no
                // scan past the statement.
                while i < ts.len()
                    && ts[i].kind != Kind::End
                    && !(ts[i].depth == depth + 1
                        && (ts[i].is(")") || ts[i].is("}") || ts[i].is("]")))
                {
                    i += 1;
                }
                if ts.get(i).is_some_and(|t| t.kind == Kind::End) {
                    return i;
                }
                i += 1;
            }
            Some(t) if t.is(".") && ts.get(i + 1).is_some_and(|n| n.ident()) => {
                i += 2;
            }
            // A dynamic field `s.(name)`: the group is skipped next.
            Some(t) if t.is(".") && ts.get(i + 1).is_some_and(|n| n.is("(")) => {
                i += 1;
            }
            _ => return i,
        }
    }
}

// A statement starting at an identifier or `[`: an assignment, or an
// expression, which may be a command such as `hold on`.
fn statement(ts: &[Token], i: usize, func: usize, out: &mut Scan) -> usize {
    let end = skip_statement(ts, i);
    let t = ts[i];
    // `[a, ~, b] = f(x)` assigns each plain name in the list.
    if t.is("[") {
        let close = (i + 1..end).find(|&k| ts[k].depth == 1 && ts[k].is("]"));
        if let Some(close) = close.filter(|&c| ts.get(c + 1).is_some_and(|n| n.is("="))) {
            let mut k = i + 1;
            while k < close {
                if ts[k].ident() && !ts[k - 1].is(".") {
                    let after = postfix_end(ts, k + 1);
                    out.assign(func, ts[k].text, after == k + 1);
                    // Indices on the left are reads, `[a(indexer()), b] = ...`.
                    expression(ts, k + 1, after, func, out);
                    k = after;
                } else {
                    k += 1;
                }
            }
            return expression(ts, close + 2, end, func, out);
        }
        return expression(ts, i, end, func, out);
    }
    let after = postfix_end(ts, i + 1);
    if ts.get(after).is_some_and(|n| n.is("=")) {
        out.assign(func, t.text, after == i + 1);
        if opaque_name(t.text) {
            out.opaque.insert(func);
        }
        // Indices on the left are reads.
        expression(ts, i + 1, after, func, out);
        return expression(ts, after + 1, end, func, out);
    }
    expression(ts, i, end, func, out)
}

// The parameters of `@(x, y) ...` at `i` are variables, never calls; the
// token after their list.
fn anonymous_parameters(
    ts: &[Token],
    mut i: usize,
    end: usize,
    func: usize,
    out: &mut Scan,
) -> usize {
    let depth = ts[i].depth + 1;
    i += 2;
    while i < end && !(ts[i].is(")") && ts[i].depth == depth) {
        if ts[i].ident() {
            out.assign(func, ts[i].text, true);
        }
        i += 1;
    }
    i
}

fn expression(ts: &[Token], mut i: usize, end: usize, func: usize, out: &mut Scan) -> usize {
    while i < end {
        let t = ts[i];
        let after_dot = i > 0 && ts[i - 1].is(".");
        // `@f` is a handle and `?C` a class's metadata: neither calls.
        let handle = i > 0 && (ts[i - 1].is("@") || ts[i - 1].is("?"));
        if t.is("@") && ts.get(i + 1).is_some_and(|p| p.is("(")) {
            i = anonymous_parameters(ts, i, end, func, out);
            continue;
        }
        // A name=value argument names an option, `plot(x, Color="r")`.
        if t.ident() && t.depth > 0 && ts.get(i + 1).is_some_and(|n| n.is("=")) {
            i += 2;
            continue;
        }
        if t.ident() && !after_dot && !keyword(t.text) && !handle {
            i = reference(ts, i, func, out);
        } else {
            i += 1;
        }
    }
    end
}

// A name in an expression, with its dotted selectors.
fn reference(ts: &[Token], i: usize, func: usize, out: &mut Scan) -> usize {
    let t = ts[i];
    if i > 0 && (ts[i - 1].is("@") || ts[i - 1].is("?")) {
        return i + 1;
    }
    // A literal local handle and plain decimal arguments introduce no
    // workspace reads or object dispatch. Require the whole statement so
    // an anonymous function saved for later cannot introduce a call.
    if t.is("feval") && t.start && t.depth == 0 {
        if let Some([open, at, target]) = ts.get(i + 1..i + 4) {
            let mut end = i + 4;
            while let Some([comma, value]) = ts.get(end..end + 2) {
                if !comma.is(",")
                    || value.kind != Kind::Number
                    || !value.text.bytes().all(|c| c.is_ascii_digit())
                {
                    break;
                }
                end += 2;
            }
            if open.is("(")
                && (!open.space_before || !t.list)
                && at.is("@")
                && target.ident()
                && ts.get(end).is_some_and(|close| close.is(")"))
                && ts.get(end + 1).is_none_or(|n| n.kind == Kind::End)
                && !opaque_name(target.text)
            {
                out.literal_handles
                    .push((out.references.len(), (end - i - 4) / 2));
                out.references.push(Reference {
                    caller: func,
                    path: vec![target.text.to_owned()],
                    line: target.line,
                    ..Default::default()
                });
                return end + 1;
            }
        }
    }
    if opaque_name(t.text) {
        out.opaque.insert(func);
    }
    let mut path = vec![t.text.to_owned()];
    let mut k = i + 1;
    while ts.get(k).is_some_and(|d| d.is(".") && !d.space_before)
        && ts.get(k + 1).is_some_and(|n| n.ident() && !n.space_before)
    {
        path.push(ts[k + 1].text.to_owned());
        k += 2;
    }
    // Command syntax, `syms x` or `hold on`: the command binds nothing, and
    // each word that is a name may be one it defines in the workspace.
    if ts.get(k).is_some_and(|n| n.kind == Kind::Command) {
        if path.len() == 1 {
            out.commands.push((func, t.text.to_owned()));
        }
        while let Some(w) = ts.get(k).filter(|n| n.kind == Kind::Command) {
            // The name a word starts with: `x`, or `f` of `syms f(t)`.
            let b = w.text.as_bytes();
            if b.first().is_some_and(|&c| name_start(c)) {
                let end = b.iter().position(|&c| !name_byte(c)).unwrap_or(b.len());
                out.assign(func, &w.text[..end], true);
            }
            k += 1;
        }
        return k;
    }
    // A blank before the parenthesis parts elements only inside `[]` or
    // `{}`: `audit (obj, x)` is a call, `[audit (obj)]` two elements.
    let first_arg = (ts
        .get(k)
        .is_some_and(|p| p.is("(") && (!p.space_before || !ts[i].list)))
    .then(|| {
        let a = ts.get(k + 1)?;
        let n = ts.get(k + 2)?;
        (a.ident() && (n.is(",") || n.is(")"))).then(|| (a.text.to_owned(), n.is(")")))
    })
    .flatten();
    let (first_arg, sole_arg) = first_arg.map_or((None, false), |(a, sole)| (Some(a), sole));
    out.references.push(Reference {
        caller: func,
        path,
        line: t.line,
        first_arg,
        sole_arg,
    });
    k
}

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    let mut parsed = Parsed::default();
    let source = String::from_utf8_lossy(src);
    let lines: Vec<_> = source.lines().collect();
    let scan = scan(&source);
    let stem = stem(path);
    for d in &scan.defs {
        let kind = d.kind.record_kind();
        let name = if d.kind == DefKind::Script {
            stem.to_owned()
        } else {
            d.name.clone()
        };
        if name.is_empty() {
            continue;
        }
        let end = d.end.clamp(d.start, lines.len().max(d.start));
        let block = lines
            .get(d.start - 1..end.min(lines.len()))
            .map_or(String::new(), |l| l.join("\n"));
        let signature = if d.kind == DefKind::Script {
            name.clone()
        } else {
            normalize(&d.signature)
        };
        let mut entity = Entity {
            name,
            kind: kind.into(),
            signature,
            start_line: d.start,
            end_line: end,
            body_hash: hash(&normalize(&block)),
            name_line: d.start,
            declaration_line: d.start,
            bodyless: d.bodyless,
            ..Default::default()
        };
        entity.fingerprint = crate::syntax::fingerprint(&entity, &block);
        parsed.entities.push(entity);
    }
    if let Some((code, detail)) = scan.error {
        parsed.failures.push(Diagnostic {
            code: code.into(),
            detail,
            file_path: path.into(),
            language: "MATLAB".into(),
            severity: "warning".into(),
            effect_scope: "file".into(),
            effect_on_semantic_completeness: if code == "E_PARSE_DEPTH_EXCEEDED" {
                "declarations above the reader's depth limit emitted; deeper ones were not read and no call in the file is bound"
            } else {
                "file parsed with syntax errors; semantic facts may be incomplete"
            }
            .into(),
        });
    }
    parsed
}

// Functions MATLAB itself provides. A file of the same name may be a
// shim that is not on the path, and an object argument may overload the
// name, so a call to one binds nothing.
const BUILTINS: &[&str] = &[
    "abs",
    "all",
    "any",
    "assert",
    "cat",
    "ceil",
    "cell",
    "cell2mat",
    "cellfun",
    "char",
    "class",
    "contains",
    "datestr",
    "deal",
    "diag",
    "disp",
    "double",
    "eps",
    "error",
    "exist",
    "exp",
    "eye",
    "false",
    "fclose",
    "fieldnames",
    "figure",
    "find",
    "fix",
    "floor",
    "fopen",
    "fprintf",
    "fread",
    "func2str",
    "fwrite",
    "getfield",
    "horzcat",
    "inputParser",
    "int32",
    "int64",
    "int8",
    "isa",
    "iscell",
    "ischar",
    "isempty",
    "isequal",
    "isfield",
    "isfinite",
    "islogical",
    "ismember",
    "isnan",
    "isnumeric",
    "isrow",
    "isscalar",
    "isstring",
    "isstruct",
    "isvector",
    "jsondecode",
    "jsonencode",
    "length",
    "linspace",
    "log",
    "log10",
    "log2",
    "logical",
    "lower",
    "max",
    "mean",
    "median",
    "min",
    "mod",
    "nargin",
    "nargout",
    "ndims",
    "nnz",
    "norm",
    "num2cell",
    "num2str",
    "numel",
    "ones",
    "pi",
    "plot",
    "prod",
    "rand",
    "randi",
    "randn",
    "regexp",
    "regexprep",
    "rem",
    "repmat",
    "reshape",
    "round",
    "setfield",
    "sign",
    "single",
    "size",
    "sort",
    "sprintf",
    "sqrt",
    "squeeze",
    "std",
    "str2double",
    "str2func",
    "strcat",
    "strcmp",
    "strcmpi",
    "strfind",
    "string",
    "strjoin",
    "strrep",
    "strsplit",
    "strtrim",
    "struct",
    "struct2cell",
    "sum",
    "true",
    "uint16",
    "uint32",
    "uint64",
    "uint8",
    "unique",
    "upper",
    "validateattributes",
    "vertcat",
    "warning",
    "zeros",
];

// Methods every handle class inherits. A parent `handle` adds no other.
const HANDLE_METHODS: &[&str] = &[
    "addlistener",
    "delete",
    "eq",
    "findobj",
    "findprop",
    "ge",
    "gt",
    "isvalid",
    "le",
    "listener",
    "lt",
    "ne",
    "notify",
];

struct Unit<'a> {
    file: &'a File,
    scan: Scan,
    // Per definition, the symbol the engine recorded for it.
    symbols: Vec<Option<usize>>,
}

impl<'a> Unit<'a> {
    fn new(file: &'a File) -> Self {
        let scan = scan(&String::from_utf8_lossy(&file.content));
        // A definition's symbol by line, kind and qualified name: `get.X`
        // and `set.X` on one line are two symbols.
        let mut at: HashMap<(usize, &str, &str), usize> = HashMap::new();
        for (k, s) in file.symbols.iter().enumerate() {
            let name = if s.kind == "script" {
                ""
            } else {
                s.qualified_name.as_str()
            };
            at.entry((s.start_line, s.kind.as_str(), name)).or_insert(k);
        }
        let symbols = scan
            .defs
            .iter()
            .map(|d| {
                let named = d.kind == DefKind::Script || !d.name.is_empty();
                let name = if d.kind == DefKind::Script {
                    ""
                } else {
                    d.name.as_str()
                };
                at.get(&(d.start, d.kind.record_kind(), name))
                    .copied()
                    .filter(|_| named)
            })
            .collect();
        Unit {
            file,
            scan,
            symbols,
        }
    }
    // The symbol the engine recorded for a definition.
    fn symbol(&self, def: usize) -> Option<&Symbol> {
        self.symbols[def].map(|k| &self.file.symbols[k])
    }
    // The primary function of a function file.
    fn primary(&self) -> Option<usize> {
        self.scan
            .defs
            .first()
            .filter(|d| d.kind == DefKind::Function && d.parent.is_none())
            .map(|_| 0)
    }
    fn class(&self) -> Option<usize> {
        self.scan
            .defs
            .first()
            .filter(|d| d.kind == DefKind::Class)
            .map(|_| 0)
    }
}

fn dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

// A folder MATLAB never adds to the path: a package, a class folder or a
// private folder.
fn hidden(path: &str) -> bool {
    dir(path)
        .split('/')
        .any(|c| c.starts_with('+') || c.starts_with('@') || c == "private")
}

// A path relative to the folder that holds the outermost package.
fn package_relative(path: &str) -> Option<String> {
    let parts: Vec<_> = path.split('/').collect();
    let start = parts.iter().position(|c| c.starts_with('+'))?;
    if parts[start..parts.len() - 1]
        .iter()
        .any(|c| !c.starts_with('+') && !c.starts_with('@'))
    {
        return None;
    }
    Some(parts[start..].join("/"))
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Function(usize, usize),
    Class(usize, usize),
    // A script file: calling its name runs it in the caller's workspace.
    Script,
}

struct Project<'a> {
    units: Vec<Unit<'a>>,
    by_path: HashMap<&'a str, usize>,
    // Function and class files on the path, by name.
    by_stem: HashMap<&'a str, Vec<usize>>,
    // Package files, `+pkg/+sub/name.m`, by that path.
    packaged: HashMap<String, Vec<usize>>,
    // Every method name a read class defines. Calling such a name as a
    // function may dispatch on its first argument, so it binds nothing.
    methods: HashSet<String>,
    // Class folders `@Name/Name.m` outside packages, by name.
    class_folders: HashMap<&'a str, Vec<usize>>,
    // By method name, the classes that define it; None for a method file
    // whose class folder holds no class that was read. A class file the
    // reader is uncertain of may define any name.
    definers: HashMap<String, Vec<Option<(usize, usize)>>>,
    uncertain_classes: Vec<(usize, usize)>,
    // Per file, the root functions whose body names a read script.
    script_callers: HashSet<(usize, usize)>,
    // A class folder's method files, `@C/run.m` for a method `run` that
    // `C` declares, with their class.
    external: HashMap<usize, (usize, usize)>,
    // `.m` files not read as MATLAB (another language, or skipped): by
    // path, by stem outside package, class and private folders, and by
    // package path. What they define when run is unknown.
    unread_paths: HashSet<&'a str>,
    unread_stems: HashSet<&'a str>,
    unread_packaged: HashSet<String>,
    overrides: RefCell<HashMap<((usize, usize), String), bool>>,
    // By class and name, what `method` answered.
    found_methods: RefCell<HashMap<((usize, usize), String), Result<Option<(usize, usize)>, ()>>>,
    ancestries: RefCell<HashMap<(usize, usize), Rc<(HashSet<(usize, usize)>, bool)>>>,
}

impl<'a> Project<'a> {
    fn new(inv: &'a Inventory) -> Self {
        let units: Vec<_> = inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language == "MATLAB")
            .map(Unit::new)
            .collect();
        let unread: Vec<&str> = inv
            .files
            .iter()
            .filter(|f| (f.skip || f.language != "MATLAB") && f.path.ends_with(".m"))
            .map(|f| f.path.as_str())
            .collect();
        let mut project = Project {
            by_path: HashMap::new(),
            by_stem: HashMap::new(),
            packaged: HashMap::new(),
            methods: HashSet::new(),
            class_folders: HashMap::new(),
            definers: HashMap::new(),
            uncertain_classes: Vec::new(),
            script_callers: HashSet::new(),
            external: HashMap::new(),
            unread_paths: HashSet::new(),
            unread_stems: HashSet::new(),
            unread_packaged: HashSet::new(),
            overrides: RefCell::default(),
            found_methods: RefCell::default(),
            ancestries: RefCell::default(),
            units: Vec::new(),
        };
        for (i, u) in units.iter().enumerate() {
            let path = u.file.path.as_str();
            project.by_path.insert(path, i);
            // MATLAB runs only `.m` files; a `.matlab` file is read for its
            // own declarations but answers no name.
            let runnable = path.ends_with(".m");
            let folder = dir(path);
            if !runnable {
            } else if let Some(rel) = package_relative(path) {
                project.packaged.entry(rel).or_default().push(i);
            } else if !hidden(path) {
                project.by_stem.entry(stem(path)).or_default().push(i);
            } else if folder.rsplit('/').next().and_then(|c| c.strip_prefix('@'))
                == Some(stem(path))
                && !hidden(folder)
            {
                project.class_folders.entry(stem(path)).or_default().push(i);
            }
            // A constructor is called as its class, not dispatched, and a
            // property accessor `get.Name` is never called by name.
            for d in &u.scan.defs {
                let class = d.parent.map(|c| u.scan.defs[c].name.as_str());
                if let (DefKind::Method { .. }, Some(class)) = (d.kind, class) {
                    let name = d.last.as_str();
                    if class != name && !d.accessor {
                        project.methods.insert(name.to_owned());
                        if let Some(c) = d.parent.filter(|_| u.class().is_some()) {
                            project
                                .definers
                                .entry(name.to_owned())
                                .or_default()
                                .push(Some((i, c)));
                        }
                    }
                }
            }
            if let Some(c) = u.class().filter(|_| u.scan.uncertain) {
                project.uncertain_classes.push((i, c));
                // Its blocks may be misread: any function it declares may
                // be a method.
                for d in &u.scan.defs {
                    project.methods.insert(d.last.clone());
                }
            }
        }
        // A function file in a class folder is a method of that class.
        for (i, u) in units.iter().enumerate() {
            let path = u.file.path.as_str();
            let Some(class) = dir(path)
                .rsplit('/')
                .next()
                .and_then(|c| c.strip_prefix('@'))
            else {
                continue;
            };
            let name = stem(path);
            if name == class {
                continue;
            }
            project.methods.insert(name.to_owned());
            let file = format!("{}/{class}.m", dir(path));
            let owner = project
                .by_path
                .get(file.as_str())
                .and_then(|&k| Some((k, units[k].class()?)));
            // The class declares it as an instance method: the file is that
            // method, and its first parameter the object.
            if let Some((k, c)) = owner {
                let qualified = format!("{}.{name}", units[k].scan.defs[c].name);
                let declared =
                    units[k].scan.defs.iter().any(|d| {
                        d.name == qualified && d.kind == DefKind::Method { static_: false }
                    });
                if declared {
                    project.external.insert(i, (k, c));
                }
            }
            project
                .definers
                .entry(name.to_owned())
                .or_default()
                .push(owner);
        }
        project.units = units;
        for path in unread {
            project.unread_paths.insert(path);
            if let Some(rel) = package_relative(path) {
                project.unread_packaged.insert(rel);
            } else if !hidden(path) {
                project.unread_stems.insert(stem(path));
            }
        }
        // A body that may run a read script, as a statement or a command,
        // runs it in its own workspace.
        let mut callers = HashSet::new();
        for (i, u) in project.units.iter().enumerate() {
            let s = &u.scan;
            let commands = s.commands.iter().map(|(caller, name)| Reference {
                caller: *caller,
                path: vec![name.clone()],
                ..Default::default()
            });
            for r in s.references.iter().cloned().chain(commands) {
                if project.runs_script(i, &r) {
                    callers.insert((i, s.roots[r.caller]));
                }
            }
        }
        project.script_callers = callers;
        project.check_handles();
        project
    }

    // Whether a class other than `class` that may extend it defines `name`,
    // so a call on an object of `class` may run that definition instead.
    fn overridden(&self, class: (usize, usize), name: &str) -> bool {
        let key = (class, name.to_owned());
        if let Some(&known) = self.overrides.borrow().get(&key) {
            return known;
        }
        let definers = self.definers.get(name).map_or(0, Vec::len);
        // Past a bound the reader does not check each definer: no answer.
        let found = definers + self.uncertain_classes.len() > DEFINERS
            || self
                .definers
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .chain(self.uncertain_classes.iter().copied().map(Some))
                .any(|d| match d {
                    None => true,
                    Some(d) => d != class && self.may_extend(d, class),
                });
        self.overrides.borrow_mut().insert(key, found);
        found
    }

    // Whether every class that defines `name` is `class` or one it
    // extends, and no class the reader is unsure of may define it.
    fn sole_definer(&self, class: (usize, usize), name: &str) -> bool {
        let ancestry = self.ancestry(class);
        self.uncertain_classes.is_empty()
            && self
                .definers
                .get(name)
                .into_iter()
                .flatten()
                .all(|d| d.is_some_and(|d| ancestry.0.contains(&d)))
    }

    // Whether `class` extends `ancestor`, or may through a parent that was
    // not read.
    fn may_extend(&self, class: (usize, usize), ancestor: (usize, usize)) -> bool {
        let ancestry = self.ancestry(class);
        ancestry.1 || ancestry.0.contains(&ancestor)
    }

    // Per class, once: the read classes it extends, itself included, and
    // whether a parent on the way was not read.
    fn ancestry(&self, class: (usize, usize)) -> Rc<(HashSet<(usize, usize)>, bool)> {
        if let Some(known) = self.ancestries.borrow().get(&class) {
            return known.clone();
        }
        let mut seen = HashSet::from([class]);
        let mut open = false;
        let mut queue = vec![class];
        while let Some((unit, _)) = queue.pop() {
            for (parent, _) in &self.units[unit].scan.parents {
                if parent.len() == 1 && parent[0] == "handle" {
                    continue;
                }
                match self.class_named(parent) {
                    // Past a bound the rest of the ancestry counts as unread.
                    Some(_) if seen.len() >= NESTING => open = true,
                    Some(p) => {
                        if seen.insert(p) {
                            queue.push(p);
                        }
                    }
                    None => open = true,
                }
            }
        }
        let ancestry = Rc::new((seen, open));
        self.ancestries.borrow_mut().insert(class, ancestry.clone());
        ancestry
    }

    // The method a call on the caller's own object of `class` runs: one
    // the class or its read parents define, when no class that may extend
    // it defines the name too.
    fn dispatch(&self, class: (usize, usize), name: &str) -> Result<Option<(usize, usize)>, ()> {
        if self.overridden(class, name) {
            return Err(());
        }
        self.method(class, name)
    }

    fn target(&self, unit: usize) -> Option<Target> {
        let u = &self.units[unit];
        if let Some(c) = u.class() {
            return (u.scan.defs[c].name == stem(&u.file.path)).then_some(Target::Class(unit, c));
        }
        if u.scan
            .defs
            .first()
            .is_some_and(|d| d.kind == DefKind::Script)
        {
            return u.file.path.ends_with(".m").then_some(Target::Script);
        }
        u.primary()
            .filter(|&p| u.scan.defs[p].name == stem(&u.file.path))
            .map(|p| Target::Function(unit, p))
    }

    // The one function or class file that answers a name on the path.
    fn on_path(&self, name: &str) -> Option<Target> {
        if BUILTINS.contains(&name) {
            return None;
        }
        // A class folder `@Name/Name.m` holds the class itself.
        let all: Vec<_> = [&self.by_stem, &self.class_folders]
            .into_iter()
            .filter_map(|m| m.get(name))
            .flatten()
            .copied()
            .collect();
        match all.as_slice() {
            [one] => self.target(*one),
            _ => None,
        }
    }

    // A package member written `pkg.sub.name`.
    fn in_package(&self, path: &[String]) -> Option<Target> {
        let (name, packages) = path.split_last()?;
        let prefix: String = packages.iter().map(|p| format!("+{p}/")).collect();
        let mut found = Vec::new();
        for rel in [
            format!("{prefix}{name}.m"),
            format!("{prefix}@{name}/{name}.m"),
        ] {
            found.extend(self.packaged.get(&rel).into_iter().flatten().copied());
        }
        match found.as_slice() {
            [one] => self.target(*one),
            _ => None,
        }
    }

    fn class_named(&self, path: &[String]) -> Option<(usize, usize)> {
        let target = if path.len() == 1 {
            self.on_path(&path[0])
        } else {
            self.in_package(path)
        };
        match target? {
            Target::Class(u, c) => Some((u, c)),
            Target::Function(..) | Target::Script => None,
        }
    }

    // The method a class or its read ancestors define. Err when a parent
    // that is not read could define it, or two parents both do.
    fn method(&self, class: (usize, usize), name: &str) -> Result<Option<(usize, usize)>, ()> {
        let key = (class, name.to_owned());
        if let Some(&known) = self.found_methods.borrow().get(&key) {
            return known;
        }
        let found = self.inherited(class, name, &mut HashSet::new(), 0);
        self.found_methods.borrow_mut().insert(key, found);
        found
    }

    // Each class is searched once, so a lattice of parents costs one visit
    // per class and a cycle ends.
    fn inherited(
        &self,
        (unit, class): (usize, usize),
        name: &str,
        visited: &mut HashSet<(usize, usize)>,
        depth: usize,
    ) -> Result<Option<(usize, usize)>, ()> {
        // A deeper chain than the reader follows leaves no answer.
        if depth > NESTING {
            return Err(());
        }
        if !visited.insert((unit, class)) {
            return Ok(None);
        }
        let u = &self.units[unit];
        if u.scan.uncertain {
            return Err(());
        }
        let qualified = format!("{}.{name}", u.scan.defs[class].name);
        let declared = u.scan.by_name.get(&qualified).copied();
        if let Some(i) = declared {
            let d = &u.scan.defs[i];
            match d.kind {
                DefKind::Method { .. } if !d.bodyless => return Ok(Some((unit, i))),
                DefKind::Method { .. } => {}
                _ => return Err(()),
            }
        }
        // A method in its own file of the class folder.
        let folder = dir(&u.file.path);
        if folder
            .rsplit('/')
            .next()
            .is_some_and(|c| c.starts_with('@'))
        {
            let path = format!("{folder}/{name}.m");
            if let Some(&m) = self.by_path.get(path.as_str()) {
                return match self.units[m].primary() {
                    Some(p) if self.units[m].scan.defs[p].name == name => Ok(Some((m, p))),
                    _ => Err(()),
                };
            }
        }
        // An abstract method, or one declared for a file that was not read.
        if let Some(i) = declared {
            return Ok(Some((unit, i)));
        }
        let mut found = None;
        for (parent, _) in &u.scan.parents {
            if parent.len() == 1 && parent[0] == "handle" {
                if HANDLE_METHODS.contains(&name) {
                    return Err(());
                }
                continue;
            }
            let class = self.class_named(parent).ok_or(())?;
            if let Some(m) = self.inherited(class, name, visited, depth + 1)? {
                if found.is_some_and(|f| f != m) {
                    return Err(());
                }
                found = Some(m);
            }
        }
        Ok(found)
    }

    // A literal handle can still refer to a dynamically loaded function,
    // and the dispatcher itself may be shadowed. Keep those callers opaque.
    fn check_handles(&mut self) {
        if !self
            .units
            .iter()
            .any(|u| !u.scan.literal_handles.is_empty())
        {
            return;
        }
        let replaced = self
            .unread_paths
            .iter()
            .any(|p| stem(p).eq_ignore_ascii_case("feval"))
            || self.units.iter().any(|u| {
                stem(&u.file.path).eq_ignore_ascii_case("feval")
                    || u.scan.defs.iter().any(|d| {
                        d.last.eq_ignore_ascii_case("feval") || d.name.eq_ignore_ascii_case("feval")
                    })
            });
        for (unit, u) in self.units.iter().enumerate() {
            let scan = &u.scan;
            if scan.literal_handles.is_empty() {
                continue;
            }
            let indirect: HashSet<_> = scan
                .literal_handles
                .iter()
                .map(|&(slot, _)| scan.roots[scan.references[slot].caller])
                .collect();
            for &(slot, arity) in &scan.literal_handles {
                let r = &scan.references[slot];
                let name = &r.path[0];
                let local = !replaced
                    && !scan.is_variable(r.caller, "feval")
                    && !scan.is_variable(r.caller, name)
                    && self.visible(unit, r.caller, name).is_some_and(|target| {
                        let d = &scan.defs[target];
                        d.kind == DefKind::Function
                            && d.parent.is_none()
                            && d.params.len() == arity
                            && !d.params.iter().any(|p| p == "varargin")
                            && !d.bodyless
                            && !indirect.contains(&target)
                            && !self.opaque(unit, target)
                    });
                if !local {
                    self.script_callers.insert((unit, scan.roots[r.caller]));
                }
            }
        }
    }

    // Whether a function's body binds nothing: it evaluates text or
    // imports names, or it runs a read script, which may assign any name
    // in its workspace.
    fn opaque(&self, unit: usize, caller: usize) -> bool {
        let s = &self.units[unit].scan;
        s.is_opaque(caller) || self.script_callers.contains(&(unit, s.roots[caller]))
    }

    // Whether a name the caller writes may run a script, in two steps.
    // A nearer binding the resolution proves takes the name first: a
    // variable, a nested or local function, a private file (a private
    // script runs), or a proven call on the caller's own object. Otherwise
    // any `.m` file the name reaches on the path, in its package or in the
    // private folder counts when it may run as a script: a read script, a read file that defines
    // no function or class, or a file not read as MATLAB, however many
    // files share the name and whatever class defines it as a method.
    fn runs_script(&self, unit: usize, r: &Reference) -> bool {
        let s = &self.units[unit].scan;
        let (caller, path) = (r.caller, &r.path[..]);
        let Some((name, packages)) = path.split_last() else {
            return false;
        };
        let head = path[0].as_str();
        if s.is_variable(caller, head) {
            return false;
        }
        // A read file may run as a script when it is one, or defines no
        // function or class; one that defines either runs as that, whatever
        // its name.
        let unknown = |k: usize| {
            let defs = &self.units[k].scan.defs;
            defs.first().is_some_and(|d| d.kind == DefKind::Script)
                || !defs
                    .iter()
                    .any(|d| matches!(d.kind, DefKind::Function | DefKind::Class))
        };
        if let [_] = path {
            if self.visible(unit, caller, head).is_some() {
                return false;
            }
            if let Some(p) = self.private_file(unit, head) {
                return unknown(p);
            }
            if self
                .unread_paths
                .contains(self.private_path(unit, head).as_str())
            {
                return true;
            }
            // A proven call on the caller's own object runs the method.
            if let Ok(Some(_)) = self.own_dispatch(unit, r) {
                return false;
            }
            return self.unread_stems.contains(head)
                || self
                    .by_stem
                    .get(head)
                    .into_iter()
                    .flatten()
                    .any(|&k| unknown(k));
        }
        let prefix: String = packages.iter().map(|p| format!("+{p}/")).collect();
        let rel = format!("{prefix}{name}.m");
        self.unread_packaged.contains(&rel)
            || self
                .packaged
                .get(&rel)
                .into_iter()
                .flatten()
                .any(|&k| unknown(k))
    }

    // `m(obj, ...)` on the caller's own object: the method it dispatches to;
    // Ok(None) where the call passes no such object or the class lacks the
    // method; Err where a class that may extend it, or another class that
    // may dominate a further argument, may define it.
    fn own_dispatch(&self, unit: usize, r: &Reference) -> Result<Option<(usize, usize)>, ()> {
        let head = r.path[0].as_str();
        let (Some(o), Some(class)) = self.own(unit, r.caller) else {
            return Ok(None);
        };
        if r.path.len() != 1
            || r.first_arg.as_deref() != Some(o)
            || !(r.sole_arg || self.sole_definer(class, head))
        {
            return Ok(None);
        }
        self.dispatch(class, head)
    }

    // The nested or local function of the caller's file a name calls: the
    // caller's own nested functions, those of each enclosing function, then
    // the file's local functions.
    fn visible(&self, unit: usize, caller: usize, head: &str) -> Option<usize> {
        let s = &self.units[unit].scan;
        let mut scope = Some(caller);
        while let Some(f) = scope {
            if let Some(n) = s.child(Some(f), head) {
                return Some(n);
            }
            scope = s.defs[f]
                .parent
                .filter(|&p| s.defs[p].kind != DefKind::Class);
        }
        s.child(None, head)
    }

    // The file of the caller's `private/` folder a name calls.
    fn private_file(&self, unit: usize, head: &str) -> Option<usize> {
        self.by_path
            .get(self.private_path(unit, head).as_str())
            .copied()
    }

    // Where the caller's `private/` folder holds a file of that name.
    fn private_path(&self, unit: usize, head: &str) -> String {
        let folder = dir(&self.units[unit].file.path);
        if folder == "private" || folder.ends_with("/private") {
            format!("{folder}/{head}.m")
        } else if folder.is_empty() {
            format!("private/{head}.m")
        } else {
            format!("{folder}/private/{head}.m")
        }
    }

    fn resolve_reference(&self, unit: usize, r: &Reference) -> Option<(usize, usize)> {
        let s = &self.units[unit].scan;
        if s.uncertain || s.defs[r.caller].kind == DefKind::Script || self.opaque(unit, r.caller) {
            return None;
        }
        self.lookup(unit, r)
    }

    // The caller's own object and its class: a method's object parameter,
    // or the first parameter of a class folder's method file and of the
    // functions nested in it.
    fn own(&self, unit: usize, caller: usize) -> (Option<&str>, Option<(usize, usize)>) {
        let s = &self.units[unit].scan;
        if let Some(c) = s.class_of(caller) {
            return (s.self_param(caller), Some((unit, c)));
        }
        match self.external.get(&unit) {
            Some(&class) if s.roots[caller] == 0 => (s.primary_object.as_deref(), Some(class)),
            _ => (None, None),
        }
    }

    // What a name answers in MATLAB's order: a variable, a nested or local
    // function, a private file, the caller's own object, then the path.
    // A read script answers nothing: it binds no edge.
    fn lookup(&self, unit: usize, r: &Reference) -> Option<(usize, usize)> {
        let u = &self.units[unit];
        let s = &u.scan;
        let caller = r.caller;
        let head = r.path[0].as_str();
        let (own, own_class) = self.own(unit, caller);
        if s.is_variable(caller, head) {
            // `obj.method(...)` on the method's own object.
            return match (&r.path[..], own, own_class) {
                ([_, name], Some(o), Some(class)) if o == head => {
                    self.dispatch(class, name).ok()?
                }
                _ => None,
            };
        }
        if r.path.len() > 1 {
            let mut found = Vec::new();
            if let (2, Some(class)) = (r.path.len(), self.class_named(&r.path[..1])) {
                if let Ok(Some(m)) = self.method(class, &r.path[1]) {
                    found.push(m);
                }
            }
            match self.in_package(&r.path) {
                Some(Target::Function(a, b) | Target::Class(a, b)) => found.push((a, b)),
                Some(Target::Script) | None => {}
            }
            if let Some(class) = self
                .class_named(&r.path[..r.path.len() - 1])
                .filter(|_| r.path.len() > 2)
            {
                if let Ok(Some(m)) = self.method(class, r.path.last()?) {
                    found.push(m);
                }
            }
            return match found.as_slice() {
                [one] => Some(*one),
                _ => None,
            };
        }
        if let Some(n) = self.visible(unit, caller, head) {
            return Some((unit, n));
        }
        if let Some(p) = self.private_file(unit, head) {
            return match self.target(p)? {
                Target::Function(a, b) => Some((a, b)),
                Target::Class(..) | Target::Script => None,
            };
        }
        match self.own_dispatch(unit, r) {
            Ok(Some(m)) => return Some(m),
            Ok(None) => {}
            Err(()) => return None,
        }
        if self.methods.contains(head) {
            return None;
        }
        match self.on_path(head)? {
            Target::Function(a, b) | Target::Class(a, b) => Some((a, b)),
            Target::Script => None,
        }
    }
}

fn relation(
    from: &Symbol,
    to: &Symbol,
    kind: &str,
    line: usize,
    text: &str,
    reason: &str,
) -> Relation {
    let local = from.file_path == to.file_path;
    Relation {
        record_type: "relation",
        from_id: from.id.clone(),
        to_id: to.id.clone(),
        kind: kind.into(),
        confidence: if local { 0.95 } else { 0.9 },
        reason: reason.into(),
        target_kind: "symbol".into(),
        provenance: "EXTRACTED".into(),
        relation_scope: if local { "file" } else { "module" }.into(),
        resolution: if local { "exact" } else { "import_resolved" }.into(),
        evidence: vec![Evidence::new(
            if kind == "CALLS" || kind == "CONSTRUCTS" {
                "call_site"
            } else {
                "parent_type"
            },
            &from.file_path,
            line,
            line,
            text,
        )],
        ..Default::default()
    }
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let project = Project::new(inv);
    for (i, u) in project.units.iter().enumerate() {
        if let Some(class) = u.class() {
            for (parent, line) in &u.scan.parents {
                let (Some(from), Some((t, c))) = (u.symbol(class), project.class_named(parent))
                else {
                    continue;
                };
                let Some(to) = project.units[t].symbol(c) else {
                    continue;
                };
                let text = parent.join(".");
                for kind in ["EXTENDS", "INHERITS"] {
                    emit(relation(
                        from,
                        to,
                        kind,
                        *line,
                        &text,
                        "MATLAB class parent",
                    ));
                }
            }
        }
        let mut seen = HashSet::new();
        for r in &u.scan.references {
            let Some((t, d)) = project.resolve_reference(i, r) else {
                continue;
            };
            let (Some(from), Some(to)) = (u.symbol(r.caller), project.units[t].symbol(d)) else {
                continue;
            };
            let constructs = project.units[t].scan.defs[d].kind == DefKind::Class;
            let kind = if constructs { "CONSTRUCTS" } else { "CALLS" };
            if !seen.insert((from.id.clone(), to.id.clone(), kind, r.line)) {
                continue;
            }
            let reason = if constructs {
                "MATLAB class constructor call"
            } else {
                "MATLAB function call"
            };
            emit(relation(from, to, kind, r.line, &r.path.join("."), reason));
        }
    }
}

fn stem(path: &str) -> &str {
    let base = path.rsplit('/').next().unwrap_or(path);
    base.rsplit_once('.').map_or(base, |(s, _)| s)
}

#[test]
fn matlab_literal_handle_requires_static_local_target_and_builtin_dispatch() {
    fn edges(body: &str, other: &str) -> Vec<String> {
        let source = format!("function probe()\n{body}\nnextstep();\nend\nfunction charge()\nend\nfunction nextstep()\nend\n{other}");
        let inventory = Inventory {
            full: true,
            files: vec![File {
                path: "probe.m".into(),
                language: "MATLAB".into(),
                content: source.into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let project = Project::new(&inventory);
        let scan = &project.units[0].scan;
        scan.references
            .iter()
            .filter(|r| r.caller == 0)
            .filter_map(|r| project.resolve_reference(0, r))
            .map(|(_, idx)| scan.defs[idx].name.clone())
            .collect()
    }
    assert_eq!(edges("feval(@charge);", ""), ["charge", "nextstep"]);
    let target = "function invoice(a,b)\nend";
    assert_eq!(
        edges("feval(@invoice, 1, 2);", target),
        ["invoice", "nextstep"]
    );
    for statement in [
        "feval(@invoice, arg, 2);",
        "feval(@invoice, 1);",
        "saved = @() feval(@invoice, 1, 2);",
    ] {
        assert!(edges(statement, target).is_empty(), "{statement}");
    }
    for statement in [
        "feval('charge');",
        "feval(@charge, 1);",
        "feval(@missing);",
        "saved = @() feval(@charge);",
        "feval(@eval);",
        "feval(@working);",
        "feval = @charge; feval(@charge);",
    ] {
        assert!(
            edges(statement, "function working()\neval('x = 1');\nend").is_empty(),
            "{statement}"
        );
    }
    assert!(edges("feval(@charge);", "function feval(handle)\nend").is_empty());
}

#[cfg(test)]
#[path = "../../../matlab/tests.rs"]
mod tests;
