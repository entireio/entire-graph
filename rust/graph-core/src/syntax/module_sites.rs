//! Collect static module references before the native tree is released.
//! Byte ranges keep call ownership precise even on shared lines.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

#[derive(Debug, Default)]
pub(crate) struct Sites {
    pub imports: Vec<Import>,
    // Dart library directives: re-exported libraries with their show/hide
    // combinators, part files, and the library a part belongs to.
    pub exports: Vec<Import>,
    pub parts: Vec<String>,
    pub part_of: Option<String>,
    pub calls: Vec<Call>,
    pub locals: HashMap<String, Vec<Local>>,
    pub clauses: HashMap<usize, std::ops::RangeInclusive<usize>>,
    pub shell: Option<Shell>,
}

/// What a shell file may do to the variables of a shell that sources it.
#[derive(Debug, Default)]
pub(crate) struct Shell {
    // The names the file mentions other than by a read.
    pub written: HashSet<String>,
    // `eval`, or a write to a computed name: any variable may change.
    pub opaque: bool,
    // Every `source` or `.` in the file, in source order.
    pub sources: Vec<Sourced>,
    // A `cd`, `pushd` or `popd` outside a child shell: a relative directory
    // names another place after the file runs.
    pub moves: bool,
    // A function named `dirname`, `pwd` or `cd`, which changes what every
    // own-directory form computes.
    pub redefines: bool,
}

/// One `source` or `.`: the file it runs, when that is a static path.
#[derive(Debug)]
pub(crate) struct Sourced {
    pub spec: Option<String>,
    pub guard: Option<Guard>,
    // Built from `$0`, which in a file that is itself sourced names the
    // script that sourced it, not that file.
    pub zero: bool,
}

/// A read of a variable that holds the script's own directory after a
/// `source` or `.` runs other text in the same shell: it holds the directory
/// only when each sourced file resolves in the repository and leaves the
/// variable alone. Which files those are is known only after parsing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Guard {
    // None for a direct `"$(dirname "$0")/b.sh"`.
    pub variable: Option<String>,
    // Relative to where the script started, so a move changes it too.
    pub relative: bool,
    // Indexes into the file's `Shell::sources`.
    pub sources: Vec<usize>,
}

#[derive(Debug)]
pub(crate) struct Local {
    pub scope: Range<usize>,
    // Only a local function has a declaration we can link to.
    pub function: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct Import {
    pub spec: String,
    pub filters: Vec<(bool, Vec<String>)>,
    pub alias: String,
    pub scope: Range<usize>,
    pub guard: Option<Guard>,
}

#[derive(Debug)]
pub(crate) struct Call {
    pub name: String,
    pub span: Range<usize>,
    pub line: usize,
    pub script: bool,
    // The language of a script run through an interpreter such as
    // `python3 tool.py`. Without one a script is in the caller's language.
    pub language: Option<&'static str>,
    pub arity: Option<usize>,
    pub awaited: bool,
    pub guard: Option<Guard>,
}

/// How a shell path built from the script's own directory is spelled in a
/// module reference, whichever variable or substitution named that
/// directory. It resolves beside the script and nowhere else, and it is the
/// spelling the edge's evidence shows. Import specs reach the resolver as
/// plain strings, so the mode travels in the spelling; `literal` rejects `$`,
/// so no literal path can carry it.
pub(crate) const OWN_DIR: &str = "$(dirname \"$0\")/";

// The interpreters that run a script file named by their first argument,
// with the language that file must be in. `None` for `bash` and `sh`: their
// script is in the caller's own language.
fn interpreter(command: &str) -> Option<Option<&'static str>> {
    Some(match command {
        "bash" | "sh" => None,
        "python" | "python2" | "python3" => Some("Python"),
        "node" | "nodejs" => Some("JavaScript"),
        "ruby" => Some("Ruby"),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Value {
    // The script's own directory.
    Dir,
    // `local here` with no value: empty until its function assigns it.
    Declared,
}

// One write to a shell variable: where it happens, the range it reaches,
// the function it is in, and what it stores. A write reaches the whole file
// unless a subshell, a pipeline stage or a command substitution holds it,
// it is `local` (or `declare`, `typeset`) to its function, or it sits in a
// branch of a conditional, a loop or a `case`, which may not run.
struct Write {
    at: usize,
    scope: Range<usize>,
    function: Option<Range<usize>>,
    value: Value,
    dir: Dir,
}

// The script's own directory as a value assigns it.
#[derive(Clone, Copy, Default)]
struct Dir {
    // `$(cd "$(dirname "$0")" && pwd)` is absolute; `$(dirname "$0")` is
    // relative to the directory the script started in.
    absolute: bool,
    // Built from `$0` rather than `BASH_SOURCE`.
    zero: bool,
}

// A path under the script's own directory: its spelling, what the files
// sourced before it must leave alone, and whether it was built from `$0`.
struct OwnPath {
    spec: String,
    guard: Option<Guard>,
    zero: bool,
}

// A `cd`, `pushd` or `popd`: where it ends, the child shell it stays in, and
// whether it is in a function, which may be called anywhere.
struct Move {
    end: usize,
    confine: Option<Range<usize>>,
    in_function: bool,
}

// The shell variables of one file that hold the script's own directory,
// such as `here=$(cd "$(dirname "$0")" && pwd)`, and the function bodies.
// A variable qualifies only when every place the file names it is a read,
// a declaration that keeps its value, or such an assignment. Any other
// mention, by any command, leaves it unknown for the whole file, so the
// commands that write a variable they name need no list. Only a write to a
// computed name, which names no variable, is recognised by its builtin, and
// only the builtins that run text as code read `NAME=` in an argument as an
// assignment.
#[derive(Default)]
struct OwnDirs {
    writes: HashMap<String, Vec<Write>>,
    functions: Vec<Range<usize>>,
    // Names the file mentions other than by a read or an own-directory
    // assignment.
    unknown: HashSet<String>,
    // `eval`, or a write to a computed name: any variable may change.
    opaque: bool,
    // Each `source` or `.`, and the word naming the file it runs: none for
    // a process substitution, a here-document or a here-string.
    sources: Vec<(Range<usize>, Option<Node>)>,
    moves: Vec<Move>,
    // Loop bodies, which run again after any command in them.
    loops: Vec<Range<usize>>,
    // Declarations that make a name read-only, by name: their span and
    // whether they are in a function. A later assignment fails.
    frozen: HashMap<String, Vec<(Range<usize>, bool)>>,
    // A function named `dirname`, `pwd` or `cd`.
    redefines: bool,
}

// The builtins that run an argument as code or as an assignment, where
// `here=x` in an argument writes `here`. Anywhere else it is text.
fn evaluates(command: Option<&str>) -> bool {
    command.is_none_or(|name| {
        matches!(
            name,
            "let"
                | "eval"
                | "trap"
                | "alias"
                | "declare"
                | "typeset"
                | "local"
                | "export"
                | "readonly"
                | "mapfile"
                | "readarray"
                | "complete"
                | "compgen"
                | "bind"
        )
    })
}

// A command's name and arguments with any `builtin` or `command` before it
// removed: `command eval x` runs `eval` with `x`. No name when it is
// computed.
fn command_words(command: Node, src: &str) -> (Option<String>, Vec<Node>) {
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let mut args = arguments(command);
    let mut name = command
        .field(b"name")
        .and_then(|c| unquoted(unwrap(c, b"command_name"), src));
    while matches!(name.as_deref(), Some("builtin" | "command")) {
        while args.first().is_some_and(|a| text(*a).starts_with('-')) {
            args.remove(0);
        }
        name = (!args.is_empty())
            .then(|| unquoted(args.remove(0), src))
            .flatten();
    }
    (name, args)
}

// The narrower of two nested ranges.
fn narrower(a: Option<Range<usize>>, b: Option<Range<usize>>) -> Option<Range<usize>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if a.len() <= b.len() { a } else { b }),
        (a, b) => a.or(b),
    }
}

// What a word with no expansion in it stands for once its quotes and
// backslashes are removed: `h\ere`, `"her""e"` and `$'here'` all stand
// for `here`. None when the word expands anything.
fn unquoted(node: Node, src: &str) -> Option<String> {
    let text = src.get(node.start()..node.end()).unwrap_or_default();
    let unescape = |s: &str| {
        let mut out = String::new();
        let mut escaped = false;
        for c in s.chars() {
            match c {
                '\\' if !escaped => escaped = true,
                _ => {
                    out.push(c);
                    escaped = false;
                }
            }
        }
        out
    };
    match node.ty() {
        b"word" | b"number" | b"string_content" => Some(unescape(text)),
        b"raw_string" => Some(text.trim_matches('\'').into()),
        b"ansi_c_string" => Some(ansi_c(text.strip_prefix("$'")?.strip_suffix('\'')?)),
        b"string" | b"concatenation" => {
            node.children()
                .into_iter()
                .try_fold(String::new(), |mut out, part| {
                    out.push_str(&unquoted(part, src)?);
                    Some(out)
                })
        }
        _ => None,
    }
}

// The text of a `$'...'` string with its escapes decoded: `\x68`, `\150`,
// `\u0068` and `\U00000068` all stand for `h`.
fn ansi_c(body: &str) -> String {
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(kind) = chars.next() else {
            break;
        };
        let (radix, width) = match kind {
            'x' => (16, 2),
            'u' => (16, 4),
            'U' => (16, 8),
            '0'..='7' => (8, 2),
            'n' => {
                out.push('\n');
                continue;
            }
            't' => {
                out.push('\t');
                continue;
            }
            other => {
                out.push(other);
                continue;
            }
        };
        let mut digits = String::new();
        if radix == 8 {
            digits.push(kind);
        }
        while digits.len() < width + usize::from(radix == 8) {
            match chars.peek() {
                Some(d) if d.is_digit(radix) => digits.push(*d),
                _ => break,
            }
            chars.next();
        }
        let code = u32::from_str_radix(&digits, radix).ok();
        out.extend(code.and_then(char::from_u32));
    }
    out
}

// A word with no expansion in it.
fn fixed(node: Node, src: &str) -> bool {
    unquoted(node, src).is_some()
}

// Whether `c` may be part of a shell variable name.
fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

// The variables a word names as a target, after quote removal: its leading
// name when nothing, `=`, `+=` or `[` follows, as in `read here` or
// `let here=1`; the same after an option letter, as in `printf -vhere`;
// and any name an arithmetic assignment in the word writes, as in
// `let x=here=1` or `'here = 1'`. Each name says whether the word spells
// an assignment to it, which only a builtin that evaluates its arguments
// performs. The grammar leaves a command's arguments as opaque words, so
// this reads the one word, never the surrounding source.
fn named(word: &str) -> Vec<(&str, bool)> {
    let leading = |w: &str| -> Option<(usize, bool)> {
        let end = w.find(|c: char| !name_char(c)).unwrap_or(w.len());
        let (name, rest) = w.split_at(end);
        let name_like = name.chars().next().is_some_and(|c| !c.is_ascii_digit());
        let assigns = rest.starts_with('=') || rest.starts_with("+=");
        let target = rest.is_empty() || rest.starts_with('[') || assigns;
        (name_like && target).then_some((end, assigns))
    };
    // An option names a variable only as the whole value attached to a
    // one-letter flag, as in `-vhere`; a long option such as `--root` or
    // `--dir=x` names none.
    if let Some(option) = word.strip_prefix('-') {
        let attached = option
            .strip_prefix(|c: char| c.is_ascii_alphabetic())
            .filter(|_| !option.starts_with('-'));
        return attached
            .filter(|a| leading(a) == Some((a.len(), false)))
            .map(|a| (a, false))
            .into_iter()
            .collect();
    }
    let mut names = vec![];
    names.extend(leading(word).map(|(end, assigns)| (&word[..end], assigns)));
    const ASSIGN: [&str; 12] = [
        "+=", "-=", "*=", "/=", "%=", "<<=", ">>=", "&=", "^=", "|=", "++", "--",
    ];
    let mut start = None;
    for (i, c) in word.char_indices().chain([(word.len(), ' ')]) {
        match (name_char(c), start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                start = None;
                let name = &word[from..i];
                let after = word[i..].trim_start();
                let before = word[..from].trim_end();
                let assigns = (after.starts_with('=') && !after.starts_with("=="))
                    || ASSIGN.iter().any(|op| after.starts_with(op))
                    || before.ends_with("++")
                    || before.ends_with("--");
                if assigns && !name.starts_with(|c: char| c.is_ascii_digit()) {
                    names.push((name, true));
                }
            }
            _ => {}
        }
    }
    names
}

// The part of `n` that its `child` runs in when that part may not run:
// a branch of `if`, `case`, `&&` or `||`, or anything in a loop.
fn branch(n: Node, child: Node) -> Option<Range<usize>> {
    match n.ty() {
        b"if_statement" | b"elif_clause" => {
            if matches!(child.ty(), b"elif_clause" | b"else_clause") {
                return Some(child.start()..child.end());
            }
            let all = n.all_children();
            let then = all.iter().find(|c| c.ty() == b"then")?.end();
            // The condition runs whenever the statement does.
            if child.start() < then {
                return None;
            }
            let end = all
                .iter()
                .find(|c| {
                    c.start() >= then && matches!(c.ty(), b"elif_clause" | b"else_clause" | b"fi")
                })
                .map_or(n.end(), |c| c.start());
            Some(then..end)
        }
        b"case_statement" if child.ty() == b"case_item" => Some(child.start()..child.end()),
        b"while_statement" | b"for_statement" | b"c_style_for_statement" => {
            Some(n.start()..n.end())
        }
        b"list" => {
            let all: Vec<_> = n
                .all_children()
                .into_iter()
                .filter(|c| c.ty() != b"comment")
                .collect();
            let [_, op, right] = all.as_slice() else {
                return None;
            };
            (matches!(op.ty(), b"&&" | b"||") && right.start() == child.start())
                .then(|| child.start()..child.end())
        }
        _ => None,
    }
}

// Whether `read` stores into a computed name: a computed operand, or a
// computed value of `-a`. The values of its other options are text.
fn read_target_computed(args: &[Node], src: &str) -> bool {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let Some(word) = unquoted(*arg, src).filter(|w| w.starts_with('-')) else {
            if !fixed(*arg, src) {
                return true;
            }
            continue;
        };
        for (i, letter) in word.char_indices().skip(1) {
            let attached = i + 1 < word.len();
            if letter == 'a' && !attached && rest.next().is_some_and(|a| !fixed(*a, src)) {
                return true;
            }
            if "adinNptu".contains(letter) {
                if !attached && letter != 'a' {
                    rest.next();
                }
                break;
            }
        }
    }
    false
}

impl OwnDirs {
    fn collect(root: Node, src: &str) -> Self {
        let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
        let mut dirs = Self::default();
        // Names declared `local` so far, by the start of their function.
        let mut locals = HashSet::<(usize, String)>::new();
        // Variable names, by position, that a read or an own-directory
        // assignment mentions.
        let mut known = HashSet::<usize>::new();
        // The assignments of a declaration that keeps their value as it is
        // assigned, by position, and whether each is local to its function.
        let mut declared = HashMap::<usize, bool>::new();
        type Span = Option<Range<usize>>;
        // `prose`: in an argument of a command that does not evaluate it.
        let mut stack = vec![(
            root,
            root,
            Span::None,
            Span::None,
            Span::None,
            false,
            false,
            0,
        )];
        while let Some((n, parent, function, confine, within, arith, prose, depth)) = stack.pop() {
            if depth >= LIMIT {
                continue;
            }
            let function = if n.ty() == b"function_definition" {
                dirs.functions.push(n.start()..n.end());
                let name = n.field(b"name").and_then(|c| unquoted(c, src));
                dirs.redefines |= matches!(name.as_deref(), Some("dirname" | "pwd" | "cd"));
                Some(n.start()..n.end())
            } else {
                function
            };
            if matches!(
                n.ty(),
                b"while_statement" | b"for_statement" | b"c_style_for_statement"
            ) {
                dirs.loops.push(n.start()..n.end());
            }
            // Each of these runs in a child shell, whose writes stay there.
            let inner = matches!(
                n.ty(),
                b"subshell" | b"command_substitution" | b"process_substitution"
            );
            // A statement that `&` ends runs in the background, in a child
            // shell too.
            let all = n.all_children();
            let background: HashSet<usize> = all
                .windows(2)
                .filter(|p| p[1].ty() == b"&")
                .map(|p| p[0].start())
                .collect();
            // Inside `$(( ))`, `(( ))` or a `for (( ))` header, `=` assigns.
            let arith = match n.ty() {
                b"arithmetic_expansion" | b"c_style_for_statement" => true,
                b"command_substitution" | b"do_group" | b"compound_statement" => false,
                _ => arith,
            };
            let words = (n.ty() == b"command").then(|| command_words(n, src));
            let name_end = n.field(b"name").map(|c| c.end());
            for child in n.children().into_iter().rev() {
                // An argument is text unless its command evaluates it. A
                // value, or a command in a substitution, starts afresh.
                let prose = match n.ty() {
                    b"command" => {
                        name_end.is_some_and(|end| child.start() >= end)
                            && child.ty() != b"variable_assignment"
                            && !evaluates(words.as_ref().and_then(|w| w.0.as_deref()))
                    }
                    b"variable_assignment"
                    | b"declaration_command"
                    | b"command_substitution"
                    | b"process_substitution"
                    | b"subshell"
                    | b"arithmetic_expansion" => false,
                    _ => prose,
                };
                let confine = if inner {
                    Some(n.start()..n.end())
                } else if n.ty() == b"pipeline" || background.contains(&child.start()) {
                    Some(child.start()..child.end())
                } else {
                    confine.clone()
                };
                let within = narrower(within.clone(), branch(n, child));
                stack.push((
                    child,
                    n,
                    function.clone(),
                    confine,
                    within,
                    arith,
                    prose,
                    depth + 1,
                ));
            }
            let in_function = |name: &str| {
                function
                    .as_ref()
                    .is_some_and(|f| locals.contains(&(f.start, name.into())))
            };
            match n.ty() {
                b"variable_name" if !known.contains(&n.start()) => {
                    dirs.unknown.insert(text(n).into());
                }
                b"word" | b"string_content" | b"raw_string" | b"ansi_c_string" | b"string"
                | b"concatenation" => {
                    if let Some(word) = unquoted(n, src) {
                        if word.trim() == "eval" {
                            dirs.opaque = true;
                        }
                        // The options of a declaration are read with it.
                        if parent.ty() == b"declaration_command" && word.starts_with(['-', '+']) {
                            continue;
                        }
                        // `echo "here=$here"` or `env here=x cmd` assigns
                        // nothing in this shell; `read here` may.
                        dirs.unknown.extend(
                            named(&word)
                                .into_iter()
                                .filter(|&(_, assigns)| !(prose && assigns))
                                .map(|(name, _)| String::from(name)),
                        );
                        // A value may be evaluated as arithmetic later, as in
                        // `x='--here'; : $((x))`, so a leading `--` or `++`
                        // there is no option.
                        if parent.ty() == b"variable_assignment" {
                            let word = word.trim_start_matches(['+', '-']);
                            dirs.unknown.extend(
                                named(word).into_iter().map(|(name, _)| String::from(name)),
                            );
                        }
                    }
                }
                b"simple_expansion" => known.extend(plain_variable(n).map(|v| v.start())),
                // A read, unless it assigns a default as `${here:=x}` does.
                b"expansion" => {
                    if !n
                        .all_children()
                        .iter()
                        .any(|c| matches!(c.ty(), b"=" | b":="))
                    {
                        for c in n.children() {
                            let c = match c.ty() {
                                b"subscript" => c.field(b"name"),
                                _ => Some(c),
                            };
                            known.extend(
                                c.filter(|c| c.ty() == b"variable_name").map(|c| c.start()),
                            );
                        }
                    }
                }
                b"declaration_command" => {
                    let keyword = n.all_children().first().map(|k| k.ty()).unwrap_or_default();
                    let local = matches!(keyword, b"local" | b"declare" | b"typeset");
                    // Only `-r` and `-x` keep a value as it is assigned:
                    // `-g` writes from a function, `-i`, `-l` and `-u`
                    // change what is stored, `-a` and `-A` make an array.
                    let mut keeps = true;
                    let mut readonly = keyword == b"readonly";
                    for c in n.children() {
                        match c.ty() {
                            b"word"
                                if unquoted(c, src).is_some_and(|w| w.starts_with(['-', '+'])) =>
                            {
                                keeps &= unquoted(c, src)
                                    .and_then(|w| w.strip_prefix('-').map(String::from))
                                    .is_some_and(|f| {
                                        !f.is_empty() && f.chars().all(|l| matches!(l, 'r' | 'x'))
                                    });
                                readonly |= text(c).starts_with('-') && text(c).contains('r');
                                // A nameref writes whatever variable it names.
                                if local && text(c).contains('n') {
                                    dirs.opaque = true;
                                }
                            }
                            b"variable_name" | b"variable_assignment" | b"word" => {}
                            // `declare "$name=x"` writes a computed name.
                            _ => dirs.opaque = true,
                        }
                    }
                    if !keeps || (keyword == b"local" && function.is_none()) {
                        continue;
                    }
                    let local = local && function.is_some();
                    for c in n.children() {
                        let name = match c.ty() {
                            b"variable_assignment" => c.field(b"name"),
                            b"variable_name" => Some(c),
                            _ => None,
                        };
                        if let Some(name) = name.filter(|_| readonly) {
                            dirs.frozen
                                .entry(text(name).into())
                                .or_default()
                                .push((n.start()..n.end(), function.is_some()));
                        }
                    }
                    for c in n.children() {
                        match c.ty() {
                            b"variable_assignment" => {
                                declared.insert(c.start(), local);
                            }
                            // `export here`, `readonly here` and, outside a
                            // function, `declare -r here` keep the value: a
                            // read.
                            b"variable_name" if !local => {
                                known.insert(c.start());
                            }
                            // `local here`, or `declare here` in a function,
                            // without a value starts an empty variable there.
                            b"variable_name" => {
                                known.insert(c.start());
                                let scope = narrower(confine.clone(), function.clone());
                                dirs.writes.entry(text(c).into()).or_default().push(Write {
                                    at: c.start(),
                                    scope: scope.unwrap_or(0..src.len()),
                                    function: function.clone(),
                                    value: Value::Declared,
                                    dir: Dir::default(),
                                });
                                if let Some(f) = &function {
                                    locals.insert((f.start, text(c).into()));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                b"variable_assignment" => {
                    let Some(name) = n.field(b"name") else {
                        continue;
                    };
                    // An element assignment such as `a[0]=x` writes an array,
                    // which no path here reads; any other name is computed.
                    if name.ty() != b"variable_name" {
                        dirs.opaque |= name.ty() != b"subscript";
                        continue;
                    }
                    let local = match parent.ty() {
                        b"declaration_command" => declared.get(&n.start()).copied(),
                        // A prefix such as `here=x cmd` sets the variable
                        // for that command only.
                        b"command" => None,
                        _ => Some(false),
                    };
                    let plain = n.all_children().iter().any(|c| c.ty() == b"=");
                    let dir = n.field(b"value").and_then(|v| own_dir(v, src));
                    let (Some(local), Some(dir)) = (local.filter(|_| plain), dir) else {
                        continue;
                    };
                    known.insert(name.start());
                    let local = local || in_function(text(name));
                    let scope = narrower(
                        narrower(confine.clone(), function.clone().filter(|_| local)),
                        within.clone(),
                    );
                    dirs.writes
                        .entry(text(name).into())
                        .or_default()
                        .push(Write {
                            at: n.start(),
                            scope: scope.unwrap_or(0..src.len()),
                            function: function.clone(),
                            value: Value::Dir,
                            dir,
                        });
                    if local {
                        if let Some(f) = &function {
                            locals.insert((f.start, text(name).into()));
                        }
                    }
                }
                // `unset "$name"` removes a computed name.
                b"unset_command" => {
                    dirs.opaque |= n
                        .children()
                        .iter()
                        .any(|c| c.ty() != b"variable_name" && !fixed(*c, src));
                }
                // `(( $name = 1 ))` assigns to the name a variable holds; a plain
                // name there is a word or a variable name.
                b"binary_expression" | b"postfix_expression" | b"unary_expression" if arith => {
                    let assigns = n.all_children().iter().any(|c| {
                        matches!(
                            c.ty(),
                            b"=" | b"+="
                                | b"-="
                                | b"*="
                                | b"/="
                                | b"%="
                                | b"<<="
                                | b">>="
                                | b"&="
                                | b"^="
                                | b"|="
                                | b"++"
                                | b"--"
                        )
                    });
                    let target = n.field(b"left").or_else(|| n.children().into_iter().next());
                    dirs.opaque |= assigns
                        && target.is_some_and(|t| {
                            !matches!(t.ty(), b"variable_name" | b"subscript") && !fixed(t, src)
                        });
                }
                // The builtins that store into a variable named by an
                // operand, or run text as commands, when that operand is
                // computed. `builtin` and `command` run the builtin they name.
                b"command" => {
                    let Some((name, args)) = words else {
                        continue;
                    };
                    let computed = |a: &Node| !fixed(*a, src);
                    // A computed operand after a flag such as `-v`, also in a
                    // group (`-np`), or attached to it (`-v"$name"`).
                    let option = |letter: char| {
                        let flags = |w: &str| {
                            w.strip_prefix('-')
                                .filter(|f| !f.starts_with('-'))
                                .map(|f| {
                                    f.chars()
                                        .take_while(|c| c.is_ascii_alphabetic())
                                        .collect::<String>()
                                })
                        };
                        args.windows(2).any(|p| {
                            unquoted(p[0], src)
                                .and_then(|w| flags(&w))
                                .is_some_and(|f| f.ends_with(letter))
                                && computed(&p[1])
                        }) || args.iter().any(|a| {
                            computed(a) && flags(text(*a)).is_some_and(|f| f.contains(letter))
                        })
                    };
                    // Code that is computed as a whole, as in `trap "$code"`:
                    // it starts with an expansion. Literal text around an
                    // expansion, as in `trap "rm -f $tmp" EXIT`, is read as
                    // words.
                    let code = |a: &Node| {
                        let mut parts = vec![];
                        flatten(*a, &mut parts);
                        parts.first().is_some_and(|p| {
                            matches!(
                                p.ty(),
                                b"simple_expansion" | b"expansion" | b"command_substitution"
                            )
                        })
                    };
                    if name.as_deref() == Some("let") {
                        // `let --here` decrements; the option rule does not apply.
                        for word in args.iter().filter_map(|a| unquoted(*a, src)) {
                            let word = word.trim_start_matches(['+', '-']);
                            dirs.unknown.extend(
                                named(word).into_iter().map(|(name, _)| String::from(name)),
                            );
                        }
                    }
                    // `source` or `.` fed a here-document or a here-string
                    // runs its text in this shell, like `eval`.
                    let fed = |r: Node| {
                        r.children()
                            .iter()
                            .any(|c| matches!(c.ty(), b"heredoc_redirect" | b"herestring_redirect"))
                    };
                    let fed = fed(n) || (parent.ty() == b"redirected_statement" && fed(parent));
                    match name.as_deref() {
                        // Other text running in this shell: a read after it
                        // holds the directory only if that text, when it is
                        // a file in the repository, leaves the variable alone.
                        Some("source" | ".") => {
                            let file = args
                                .first()
                                .filter(|a| !fed && a.ty() != b"process_substitution");
                            dirs.sources.push((n.start()..n.end(), file.copied()));
                        }
                        // A relative directory names another place once the
                        // shell has moved, unless a child shell moved.
                        Some("cd" | "pushd" | "popd") => dirs.moves.push(Move {
                            end: n.end(),
                            confine: confine.clone(),
                            in_function: function.is_some(),
                        }),
                        _ => {}
                    }
                    dirs.opaque |= match name.as_deref() {
                        Some("source" | ".") => fed,
                        Some("read") => read_target_computed(&args, src),
                        Some("mapfile" | "readarray" | "getopts" | "let") => {
                            args.iter().any(computed)
                        }
                        Some("trap") => args.iter().any(code),
                        Some("declare" | "typeset" | "local" | "export" | "readonly") => {
                            args.iter().any(|a| {
                                computed(a) || (text(*a).starts_with('-') && text(*a).contains('n'))
                            })
                        }
                        Some("printf") => option('v'),
                        Some("wait") => option('p'),
                        _ => false,
                    };
                }
                _ => {}
            }
        }
        // An assignment after a name became read-only fails and leaves the
        // value it had, so the name holds nothing known.
        for (name, frozen) in &dirs.frozen {
            let writes = dirs.writes.get(name).into_iter().flatten();
            let mut dir = writes.filter(|w| w.value == Value::Dir);
            if dir.any(|w| {
                frozen.iter().any(|(span, in_function)| {
                    !span.contains(&w.at)
                        && (w.at >= span.end || w.function.is_some() || *in_function)
                })
            }) {
                dirs.unknown.insert(name.clone());
            }
        }
        dirs
    }

    // Whether `name` holds the script's own directory where it is read at
    // `at`. A directory write that reaches the read must come first: earlier
    // in the same function, or earlier at the top level, or anywhere at the
    // top level for a read in a function, which is assumed to run after the
    // top-level assignments. A write in another function is not known to
    // have run. A `local here` with no value hides the directory until its
    // function assigns it, and from every other function, which its own may
    // call.
    fn holds(&self, name: &str, at: usize) -> bool {
        if self.opaque || self.unknown.contains(name) {
            return false;
        }
        let Some(writes) = self.writes.get(name) else {
            return false;
        };
        let function = self
            .functions
            .iter()
            .filter(|f| f.contains(&at))
            .max_by_key(|f| f.start);
        if function.is_some()
            && writes
                .iter()
                .any(|w| w.value == Value::Declared && w.function.as_ref() != function)
        {
            return false;
        }
        let visible: Vec<_> = writes.iter().filter(|w| w.scope.contains(&at)).collect();
        let dirs = || visible.iter().filter(|w| w.value == Value::Dir);
        let declared = visible
            .iter()
            .filter(|w| w.value == Value::Declared && w.at < at)
            .any(|d| !dirs().any(|w| d.at < w.at && w.at < at));
        !declared
            && dirs().any(|w| match &w.function {
                None => w.at < at || function.is_some(),
                Some(f) => Some(f) == function && w.at < at,
            })
    }

    fn in_function(&self, at: usize) -> bool {
        self.functions.iter().any(|f| f.contains(&at))
    }

    // Whether the shell may have changed directory before `at`: after a
    // `cd`, `pushd` or `popd` that is not in a child shell apart from the
    // read. One in a function may run before any read, and a read in a
    // function may run after any of them.
    fn moved(&self, at: usize) -> bool {
        let in_function = self.in_function(at);
        self.moves.iter().any(|m| {
            m.confine.as_ref().is_none_or(|c| c.contains(&at))
                && (m.end <= at || m.in_function || in_function || self.looped(m.end, at))
        })
    }

    // Whether a loop holds both positions, so the command at `end` may run
    // again before the read at `at`.
    fn looped(&self, end: usize, at: usize) -> bool {
        self.loops
            .iter()
            .any(|l| l.contains(&at) && l.start < end && end <= l.end)
    }

    // The `source` and `.` commands that may run before a read at `at`:
    // every one before it, every one in a loop around it, and every one for
    // a read in a function.
    fn guard(&self, name: Option<&str>, dir: Dir, at: usize) -> Option<Guard> {
        let in_function = self.in_function(at);
        let sources: Vec<_> = (self.sources.iter().enumerate())
            .filter(|(_, (span, _))| {
                !span.contains(&at) && (span.end <= at || in_function || self.looped(span.end, at))
            })
            .map(|(i, _)| i)
            .collect();
        (!sources.is_empty()).then(|| Guard {
            variable: name.map(String::from),
            relative: !dir.absolute,
            sources,
        })
    }

    // A path under the script's own directory, spelled as
    // `OWN_DIR` and the rest: `"$here/b.sh"`, `"${SCRIPT_DIR}/b.sh"`,
    // `$here/b.sh` or `"$(dirname "$0")/b.sh"`, with what the files sourced
    // before it must leave alone. Any other expansion in the word leaves the
    // path unknown, and so does a relative directory after the shell moved.
    fn path(&self, word: Node, src: &str) -> Option<OwnPath> {
        let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
        let mut parts = vec![];
        flatten(unwrap(word, b"command_name"), &mut parts);
        let (head, rest) = parts.split_first()?;
        if self.redefines {
            return None;
        }
        let (dir, name) = match head.ty() {
            b"command_substitution" => (own_dir(*head, src)?, None),
            b"simple_expansion" | b"expansion" => {
                let name = text(plain_variable(*head)?);
                if !self.holds(name, head.start()) {
                    return None;
                }
                let dirs = || {
                    let writes = self.writes.get(name).into_iter().flatten();
                    writes.filter(|w| w.value == Value::Dir).map(|w| w.dir)
                };
                let dir = Dir {
                    absolute: dirs().all(|d| d.absolute),
                    zero: dirs().any(|d| d.zero),
                };
                (dir, Some(name))
            }
            _ => return None,
        };
        let guard = self.guard(name, dir, head.start());
        if !dir.absolute && self.moved(head.start()) {
            return None;
        }
        let mut tail = String::new();
        for part in rest {
            let piece = match part.ty() {
                b"word" | b"string_content" => text(*part),
                b"raw_string" => text(*part).strip_prefix('\'')?.strip_suffix('\'')?,
                _ => return None,
            };
            tail.push_str(piece);
        }
        let file = tail.strip_prefix('/')?.trim_start_matches('/');
        literal(file).map(|file| OwnPath {
            spec: format!("{OWN_DIR}{file}"),
            guard,
            zero: dir.zero,
        })
    }
}

// A command's arguments: its words after the name, without redirections.
fn arguments(command: Node) -> Vec<Node> {
    let Some(name) = command.field(b"name") else {
        return vec![];
    };
    command
        .children()
        .into_iter()
        .filter(|c| c.start() >= name.end() && !c.ty().ends_with(b"_redirect"))
        .filter(|c| c.ty() != b"comment")
        .collect()
}

// The node a wrapper holds when it holds exactly one, such as the string
// of `"$(...)"` or the command name of `"$here/b.sh"`.
fn unwrap(node: Node, wrapper: &[u8]) -> Node {
    match node.children().as_slice() {
        [only] if node.ty() == wrapper => *only,
        _ => node,
    }
}

// The pieces a shell word concatenates, with quoted strings opened up.
fn flatten(word: Node, parts: &mut Vec<Node>) {
    match word.ty() {
        b"string" | b"concatenation" => {
            for part in word.children() {
                flatten(part, parts);
            }
        }
        _ => parts.push(word),
    }
}

// What a bare `$x` or `${x}` expands: no operator, default value, length
// or other token besides the opening `$` or `${` and the closing `}`.
fn bare(expansion: Node) -> Option<Node> {
    match (expansion.ty(), expansion.all_children().as_slice()) {
        (b"simple_expansion", [open, inner]) if open.ty() == b"$" => Some(*inner),
        (b"expansion", [open, inner, close]) if open.ty() == b"${" && close.ty() == b"}" => {
            Some(*inner)
        }
        _ => None,
    }
}

// The variable of a bare `$name` or `${name}` expansion.
fn plain_variable(expansion: Node) -> Option<Node> {
    bare(expansion).filter(|name| name.ty() == b"variable_name")
}

// `$0`, `${BASH_SOURCE}` or `${BASH_SOURCE[0]}`, quoted or bare: the path of
// the script itself. Whether it is `$0`.
fn this_script(word: Node, src: &str) -> Option<bool> {
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let inner = bare(unwrap(word, b"string"))?;
    let source = match inner.ty() {
        b"special_variable_name" => return (text(inner) == "0").then_some(true),
        b"variable_name" => text(inner) == "BASH_SOURCE",
        b"subscript" => {
            inner.field(b"name").map(text) == Some("BASH_SOURCE")
                && inner.field(b"index").map(text) == Some("0")
        }
        _ => false,
    };
    source.then_some(false)
}

// A value that is the script's own directory: `$(dirname "$0")`, which is
// relative to where the script started, or a `$(cd ... && pwd)` wrapper of
// one, which is absolute, quoted or bare, with `BASH_SOURCE` in place of
// `$0` and the options that keep the directory the same.
fn own_dir(value: Node, src: &str) -> Option<Dir> {
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let value = unwrap(value, b"string");
    if value.ty() != b"command_substitution" {
        return None;
    }
    let statements = value.children();
    let [statement] = statements.as_slice() else {
        return None;
    };
    // The single operand after the options a command accepts here.
    let operand = |command: Node, name: &str, options: &[&str]| {
        if command.ty() != b"command" || command.field(b"name").map(text) != Some(name) {
            return None;
        }
        let args = arguments(command);
        let start = args
            .iter()
            .position(|a| !options.contains(&text(*a)))
            .unwrap_or(args.len());
        match &args[start..] {
            [only] => Some(Some(*only)),
            [] => Some(None),
            _ => None,
        }
    };
    match statement.ty() {
        b"command" => operand(*statement, "dirname", &["--"])
            .flatten()
            .and_then(|arg| this_script(arg, src))
            .map(|zero| Dir {
                absolute: false,
                zero,
            }),
        b"list" => {
            let children = statement.all_children();
            let [cd, op, pwd] = children.as_slice() else {
                return None;
            };
            // A redirection on `cd` leaves the directory unchanged.
            let cd = match cd.ty() {
                b"redirected_statement" => cd.field(b"body")?,
                _ => *cd,
            };
            let inner = operand(cd, "cd", &["-P", "-L", "--"])
                .flatten()
                .and_then(|dir| own_dir(dir, src))?;
            (op.ty() == b"&&" && matches!(operand(*pwd, "pwd", &["-P", "-L"]), Some(None)))
                .then_some(Dir {
                    absolute: true,
                    zero: inner.zero,
                })
        }
        _ => None,
    }
}

fn literal(s: &str) -> Option<&str> {
    let raw = match s.chars().next()? {
        quote @ ('\'' | '"') => s.strip_prefix(quote)?.strip_suffix(quote)?,
        _ => s,
    };
    (!raw.is_empty() && !raw.contains(['$', '`', '\\', '\n', '"', '\''])).then_some(raw)
}

pub(super) fn masked(lang: Language, src: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    match lang {
        Language::Bash => mask::bash(src).into(),
        Language::Dart => mask::dart(src).into(),
        _ => src.into(),
    }
}

fn supported(lang: Language) -> bool {
    matches!(
        lang,
        Language::Bash | Language::Dart | Language::Elixir | Language::Lua | Language::Perl
    )
}

// Cache hits need only the syntax tree, not a second declaration walk,
// symbol reconstruction or another round of signature hashing.
pub(crate) fn rebuild(f: &mut File) -> Option<Box<Sites>> {
    let (lang, grammar) = grammar_for(&f.language, &f.path, false, false)?;
    if !supported(lang) {
        return None;
    }
    let mut parser = Parser::new(grammar);
    // Parse what a cold parse parses: the identifier mask as well.
    let mut text = masked(lang, &f.content);
    if let Some(names) = mask::names_for(lang).filter(|_| !text.is_ascii()) {
        mask::identifiers(text.to_mut(), names);
    }
    let Some(tree) = super::dialect::parse(&mut parser, (lang, &f.path), &f.content, &mut text)
    else {
        f.failures.push(diagnostic(
            &f.path,
            "E_PARSE_TIMEOUT",
            "tree-sitter parse exceeded 5s while recovering module references".into(),
        ));
        return None;
    };
    collect(unsafe { ts_tree_root_node(tree.0) }, &f.content, lang)
}

// Declaration names and callable arities must use the same function head.
pub(super) fn elixir_head(call: Node, src: &[u8]) -> Option<Node> {
    let head = call
        .child(b"arguments")?
        .children()
        .into_iter()
        .find(|child| child.ty() != b"comment")?;
    if head.ty() == b"binary_operator" && head.field(b"operator")?.text(src) == b"when" {
        head.field(b"left")
    } else {
        Some(head)
    }
}

fn elixir_arity(call: Node) -> usize {
    call.child(b"arguments").map_or(0, |args| {
        args.children()
            .iter()
            .filter(|n| n.ty() != b"comment")
            .count()
    })
}

// Lua and Dart expose comments as named siblings. Skip only trivia,
// keeping actual arguments, selectors and shadowing declarations intact.
fn code_sibling(mut node: Node, next: bool) -> Option<Node> {
    loop {
        node = node.sibling(next)?;
        if !matches!(node.ty(), b"comment" | b"documentation_comment") {
            return Some(node);
        }
    }
}

pub(super) fn collect(root: Node, src: &[u8], lang: Language) -> Option<Box<Sites>> {
    use Language::*;
    if !supported(lang) {
        return None;
    }
    let src = std::str::from_utf8(src).ok()?;
    // A heredoc mask can place a node boundary inside an original UTF-8
    // character. A split token is not a usable command or argument.
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let mut sites = Sites::default();
    let mut lua_loaders = Vec::new();
    let own_dirs = (lang == Bash).then(|| OwnDirs::collect(root, src));
    // A static path: a literal word, or one under the script's own directory.
    let path = |node: Node| {
        let literal = literal(text(node)).map(|spec| OwnPath {
            spec: spec.to_owned(),
            guard: None,
            zero: false,
        });
        literal.or_else(|| own_dirs.as_ref()?.path(node, src))
    };
    let mut stack = vec![(root, root, root.end(), 0)];
    while let Some((n, parent, end, depth)) = stack.pop() {
        if depth >= LIMIT {
            continue;
        }
        let scope_end = match (lang, n.ty()) {
            (Dart, node) if node.ends_with(b"_signature") => code_sibling(n, true)
                .or_else(|| code_sibling(parent, true))
                .filter(|s| s.ty() == b"function_body")
                .map_or(n.end(), Node::end),
            (Dart, b"block" | b"function_expression" | b"type_alias")
            | (
                Lua,
                b"do_statement" | b"if_statement" | b"while_statement" | b"for_statement"
                | b"repeat_statement",
            ) => n.end(),
            (_, b"do_block" | b"function_body" | b"function_definition") => n.end(),
            _ => end,
        };
        // Lua flattens the branches of an if statement. In reverse order,
        // each else/elseif token ends the preceding branch, including its
        // aliases and any locals that shadow outer imports.
        let mut branch_end = scope_end;
        for child in n.children().into_iter().rev() {
            if lang == Lua
                && n.ty() == b"if_statement"
                && matches!(child.ty(), b"if_else" | b"if_elseif")
            {
                branch_end = child.start();
            }
            stack.push((child, n, branch_end, depth + 1));
        }
        let mut import = |spec: &str, alias: &str| {
            sites.imports.push(Import {
                spec: spec.to_owned(),
                filters: Vec::new(),
                alias: alias.to_owned(),
                scope: if lang == Lua && parent.ty() == b"variable_declaration" {
                    parent.end()
                } else {
                    n.start()
                }..end,
                guard: None,
            });
        };
        let mut call = |name: String, span: Range<usize>, script: bool| {
            let mut line = unsafe { ts_node_start_point(n).row as usize + 1 };
            // The Lua grammar can include a preceding newline in the
            // callee identifier immediately after an end keyword.
            if lang == Lua {
                line += src
                    .get(n.start()..span.start)
                    .unwrap_or_default()
                    .matches('\n')
                    .count();
            }
            sites.calls.push(Call {
                name,
                span,
                line,
                script,
                language: None,
                guard: None,
                awaited: lang == Dart && parent.ty() == b"await_expression",
                arity: (lang == Elixir).then(|| {
                    let piped = parent.ty() == b"binary_operator"
                        && parent.field(b"operator").is_some_and(|op| text(op) == "|>")
                        && parent
                            .field(b"right")
                            .is_some_and(|rhs| rhs.start() == n.start());
                    // The trailing do/end block is one keyword-list argument.
                    // Inline do: syntax is already inside the arguments node.
                    elixir_arity(n)
                        + usize::from(piped)
                        + usize::from(n.child(b"do_block").is_some())
                }),
            });
        };
        match (lang, n.ty()) {
            (Dart, b"formal_parameter" | b"initialized_variable_definition") => {
                if let Some(id) = n.field(b"name") {
                    sites
                        .locals
                        .entry(text(id).into())
                        .or_default()
                        .push(Local {
                            scope: n.end()..end,
                            function: None,
                        });
                }
            }
            (Dart, b"local_function_declaration") => {
                if let Some(head) = n.find(&[b"function_signature"]) {
                    if let Some(id) = head.field(b"name") {
                        sites
                            .locals
                            .entry(text(id).into())
                            .or_default()
                            .push(Local {
                                scope: n.start()..end,
                                function: Some(head.start()),
                            });
                    }
                }
            }
            (Dart, b"library_export") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    let filters = n
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"combinator")
                        .map(|combinator| {
                            let names = combinator
                                .children()
                                .into_iter()
                                .filter(|c| c.ty() == b"identifier")
                                .map(|c| text(c).to_owned())
                                .collect();
                            (text(combinator).starts_with("show"), names)
                        })
                        .collect();
                    sites.exports.push(Import {
                        spec: spec.to_owned(),
                        filters,
                        alias: String::new(),
                        scope: 0..0,
                        guard: None,
                    });
                }
            }
            (Dart, b"part_directive") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    sites.parts.push(spec.to_owned());
                }
            }
            (Dart, b"part_of_directive") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    sites.part_of = Some(spec.to_owned());
                }
            }
            (Dart, b"import_specification") => {
                if let Some(spec) = n.find(&[b"string_literal"]).map(text).and_then(literal) {
                    import(spec, n.child(b"identifier").map_or("", text));
                    let binding = sites.imports.last_mut().unwrap();
                    for combinator in n.children().into_iter().filter(|c| c.ty() == b"combinator") {
                        let show = text(combinator).starts_with("show");
                        let names = combinator
                            .children()
                            .into_iter()
                            .filter(|c| c.ty() == b"identifier")
                            .map(|c| text(c).to_owned())
                            .collect();
                        binding.filters.push((show, names));
                    }
                }
            }
            (Dart, b"new_expression" | b"const_object_expression") => {
                let Some(first) = n.child(b"type_identifier") else {
                    continue;
                };
                let Some(args) = n.child(b"arguments") else {
                    continue;
                };
                let span = first.start()..args.start();
                let mut name = String::new();
                for part in n.all_children() {
                    if part.start() >= span.end {
                        break;
                    }
                    if part.start() >= span.start
                        && !matches!(part.ty(), b"comment" | b"documentation_comment")
                    {
                        name.push_str(text(part));
                    }
                }
                call(name, span, false);
            }
            (Dart, b"selector") if n.child(b"argument_part").is_some() => {
                let Some(mut head) = code_sibling(n, false) else {
                    continue;
                };
                // An alias, type and named constructor can span several
                // selectors. Read the actual identifiers, preserving the
                // original span (including comments) for call masking.
                let mut members = [None; 2];
                for member in &mut members {
                    if head.ty() != b"selector" {
                        break;
                    }
                    let Some(id) = head
                        .child(b"unconditional_assignable_selector")
                        .and_then(|selector| selector.child(b"identifier"))
                    else {
                        break;
                    };
                    *member = Some(text(id));
                    let Some(prev) = code_sibling(head, false) else {
                        break;
                    };
                    head = prev;
                }
                if head.ty() == b"identifier" {
                    let mut name = text(head).to_owned();
                    for member in members.into_iter().rev().flatten() {
                        name.push('.');
                        name.push_str(member);
                    }
                    call(name, head.start()..n.start(), false);
                }
            }
            (Elixir, b"call") => {
                let Some(target) = n.field(b"target") else {
                    continue;
                };
                if target.ty() == b"dot" {
                    if let (Some(module), Some(member)) = (
                        target.field(b"left").filter(|n| n.ty() == b"alias"),
                        target.field(b"right"),
                    ) {
                        call(
                            format!("{}.{}", text(module), text(member)),
                            target.start()..target.end(),
                            false,
                        );
                    }
                } else if text(target) == "def" {
                    // Only public definitions can be called through the module.
                    if let Some(head) = elixir_head(n, src.as_bytes()) {
                        let arity = elixir_arity(head);
                        // Only top-level default operators introduce extra callable
                        // arities. Nested expressions and guards are not parameters.
                        let defaults = head.child(b"arguments").map_or(0, |args| {
                            args.children()
                                .iter()
                                .filter(|arg| {
                                    arg.ty() == b"binary_operator"
                                        && arg
                                            .field(b"operator")
                                            .is_some_and(|op| text(op) == r"\\")
                                })
                                .count()
                        });
                        sites.clauses.insert(n.start(), (arity - defaults)..=arity);
                    }
                } else if matches!(text(target), "alias" | "import" | "require" | "use") {
                    let Some(args) = n.child(b"arguments") else {
                        continue;
                    };
                    let Some(module) = args.child(b"alias").map(text) else {
                        continue;
                    };
                    // Options to use are passed to the module's __using__
                    // macro. Only alias and require introduce an explicit alias.
                    let alias = args
                        .child(b"keywords")
                        .filter(|_| matches!(text(target), "alias" | "require"))
                        .and_then(|k| {
                            k.children()
                                .into_iter()
                                .find(|p| p.field(b"key").is_some_and(|k| text(k).trim() == "as:"))
                        })
                        .and_then(|p| p.field(b"value"))
                        .map(text)
                        .unwrap_or_else(|| {
                            if text(target) == "alias" {
                                module.rsplit('.').next().unwrap()
                            } else {
                                ""
                            }
                        });
                    import(module, alias);
                }
            }
            (Perl, b"use_statement") => {
                if let Some(module) = n.field(b"module").filter(|m| m.ty() == b"package") {
                    import(text(module), "");
                }
            }
            (Perl, b"function_call_expression") => {
                if let Some(f) = n.field(b"function") {
                    if let Some((package, member)) = text(f).rsplit_once("::") {
                        call(format!("{package}.{member}"), f.start()..f.end(), false);
                    }
                }
            }
            (Perl, b"method_call_expression") => {
                if let (Some(package), Some(member)) = (
                    n.field(b"invocant").filter(|c| c.ty() == b"bareword"),
                    n.field(b"method"),
                ) {
                    call(
                        format!("{}.{}", text(package), text(member)),
                        package.start()..member.end(),
                        false,
                    );
                }
            }
            (Lua, b"function_statement") if n.child(b"local").is_some() => {
                if let Some(id) = n.child(b"identifier") {
                    sites
                        .locals
                        .entry(text(id).trim().into())
                        .or_default()
                        .push(Local {
                            scope: n.start()..end,
                            function: Some(n.start()),
                        });
                }
            }
            (Lua, b"for_numeric" | b"for_generic") => {
                // The iterator expressions still see the enclosing bindings.
                let names = if n.ty() == b"for_numeric" {
                    n.child(b"identifier").into_iter().collect()
                } else {
                    n.child(b"identifier_list")
                        .map(Node::children)
                        .unwrap_or_default()
                };
                for id in names.into_iter().filter(|c| c.ty() == b"identifier") {
                    sites
                        .locals
                        .entry(text(id).trim().into())
                        .or_default()
                        .push(Local {
                            scope: n.end()..end,
                            function: None,
                        });
                }
            }
            (Lua, b"parameter_list" | b"variable_declarator") => {
                let scope = if n.ty() == b"parameter_list" {
                    n.end()..parent.end()
                } else {
                    parent.end()..end
                };
                for name in n.children().into_iter().filter(|c| c.ty() == b"identifier") {
                    sites
                        .locals
                        .entry(text(name).trim().into())
                        .or_default()
                        .push(Local {
                            scope: scope.clone(),
                            function: None,
                        });
                }
            }
            (Lua, b"function_call") => {
                let Some(first) = n.field(b"prefix").filter(|c| c.ty() == b"identifier") else {
                    continue;
                };
                let name = text(first).trim_start();
                let next = code_sibling(first, true);
                if name == "require"
                    && next.is_some_and(|c| {
                        matches!(c.ty(), b"function_call_paren" | b"string_argument")
                    })
                {
                    let Some(arg) = n.field(b"args") else {
                        continue;
                    };
                    if let Some(spec) = literal(text(arg))
                        .filter(|_| matches!(text(arg).chars().next(), Some('\'' | '"')))
                    {
                        let alias = parent
                            .field(b"name")
                            .filter(|_| parent.ty() == b"variable_declaration")
                            .map_or("", text);
                        // Local names enter scope after their initializer.
                        // Check the loader at the call, not at the binding.
                        lua_loaders.push(first.end() - name.len());
                        import(spec, alias);
                    }
                } else if let Some(member) = next
                    .and_then(|s| {
                        if s.ty() == b"self_call_colon" {
                            code_sibling(s, true)
                        } else {
                            Some(s)
                        }
                    })
                    .filter(|s| s.ty() == b"identifier")
                {
                    call(
                        format!("{name}.{}", text(member).trim()),
                        first.end() - name.len()..member.end(),
                        false,
                    );
                }
            }
            (Bash, b"command") => {
                let Some(cmd) = n.field(b"name") else {
                    continue;
                };
                let arg = n.field(b"argument").and_then(|a| path(a).map(|s| (a, s)));
                let Some(name) = literal(text(cmd)) else {
                    // `"$here/b.sh"` runs a script under the script's own
                    // directory. Any other computed command stays unknown.
                    if let Some(found) = path(cmd) {
                        call(found.spec, cmd.start()..cmd.end(), true);
                        if let Some(script) = sites.calls.last_mut() {
                            script.guard = found.guard;
                        }
                    }
                    continue;
                };
                match name {
                    "source" | "." => {
                        if let Some((_, found)) = arg {
                            import(&found.spec, "");
                            if let Some(sourced) = sites.imports.last_mut() {
                                sourced.guard = found.guard;
                            }
                        }
                    }
                    _ if interpreter(name).is_some() => {
                        // Keep the `python3` call so a shell function of that
                        // name still resolves; `bash` and `sh` never had one.
                        if !matches!(name, "bash" | "sh") {
                            call(name.into(), cmd.start()..cmd.end(), false);
                        }
                        if let Some((a, found)) = arg {
                            call(found.spec, a.start()..a.end(), true);
                            if let Some(script) = sites.calls.last_mut() {
                                script.language = interpreter(name).flatten();
                                script.guard = found.guard;
                            }
                        }
                    }
                    _ => call(
                        name.into(),
                        cmd.start()..cmd.end(),
                        name.contains('/') || name.ends_with(".sh"),
                    ),
                }
            }
            _ => {}
        }
    }
    if lang == Lua {
        if let Some(bindings) = sites.locals.get("require") {
            // Sweep the calls in source order so expired scopes are visited
            // once. Nested initializers can start scopes out of order.
            let mut scopes: Vec<_> = bindings.iter().map(|b| &b.scope).collect();
            scopes.sort_unstable_by_key(|s| s.start);
            let mut scopes = scopes.into_iter().peekable();
            let mut shadow_end = 0;
            let mut calls = lua_loaders.into_iter();
            sites.imports.retain(|_| {
                let at = calls.next().expect("each Lua import has one loader");
                while let Some(scope) = scopes.next_if(|s| s.start <= at) {
                    shadow_end = shadow_end.max(scope.end);
                }
                at >= shadow_end
            });
        }
    }
    if let Some(dirs) = &own_dirs {
        let sources = (dirs.sources.iter())
            .map(|(_, file)| match file.and_then(path) {
                Some(found) => Sourced {
                    spec: Some(found.spec),
                    guard: found.guard,
                    zero: found.zero,
                },
                None => Sourced {
                    spec: None,
                    guard: None,
                    zero: false,
                },
            })
            .collect();
        let written = dirs.unknown.iter().chain(dirs.writes.keys()).cloned();
        sites.shell = Some(Shell {
            written: written.collect(),
            opaque: dirs.opaque,
            sources,
            moves: dirs.moves.iter().any(|m| m.confine.is_none()),
            redefines: dirs.redefines,
        });
    }
    Some(Box::new(sites))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_references_survive_comments_and_cache_rebuilds() {
        let cases = [
            (
                "main.lua",
                "Lua",
                "-- require('ghost')\nlocal s = \"require 'ghost'\"\nlocal r = require --[[α]] ('right')\nr --[[β]] .ping()",
                "right",
                "r.ping",
            ),
            (
                "main.lua",
                "Lua",
                "local r = require 'right'\nr: --[[γ]] ping()",
                "right",
                "r.ping",
            ),
            (
                "main.dart",
                "Dart",
                "// import 'ghost.dart';\nimport /*α*/ 'right.dart' as r;\nvoid f(){ print('r.ghost()'); r[0].ghost(); r /*β*/ . /*γ*/ ping /*δ*/ (); }",
                "right.dart",
                "r.ping",
            ),
            (
                "main.dart",
                "Dart",
                "import 'right.dart' as r;\nvoid f(){ new r. /* note */ Widget /*note*/ (); }",
                "right.dart",
                "r.Widget",
            ),
            (
                "main.dart",
                "Dart",
                "import 'right.dart' as r;\nvoid f(){ r /*a*/ .Widget. /*b*/ named (); }",
                "right.dart",
                "r.Widget.named",
            ),
            (
                "main.sh",
                "Bash",
                "abcé <<EOF| cat\nsource ./ghost.sh\nEOF\n# source ./ghost.sh\necho './ghost.sh'\nsource ./tool.sh\nbash ./live.sh\n",
                "./tool.sh",
                "./live.sh",
            ),
            (
                "main.ex",
                "Elixir",
                "# alias Ghost\nalias(\n # note\n Right)\nIO.puts(\"Right.ghost()\")\nRight.ping()\n",
                "Right",
                "Right.ping",
            ),
            (
                "main.pl",
                "Perl",
                "# use Wrong;\nuse Right;\nsub f { my $s = 'Wrong::ghost()'; Right::ping(); }\n",
                "Right",
                "Right.ping",
            ),
        ];
        for (path, language, src, spec, expected) in cases {
            let mut file = File {
                path: path.into(),
                language: language.into(),
                content: src.into(),
                ..Default::default()
            };
            let cold = crate::parse(&file);
            assert!(cold.failures.is_empty(), "{src}: {:?}", cold.failures);
            file.cached = true;
            for sites in [cold.module_sites.unwrap(), rebuild(&mut file).unwrap()] {
                let imports: Vec<_> = sites.imports.iter().map(|i| i.spec.as_str()).collect();
                assert_eq!(imports, [spec], "{src}");
                let count = sites.calls.iter().filter(|c| c.name == expected).count();
                assert_eq!(count, 1, "{src}: {sites:?}");
                for call in sites.calls {
                    assert!(src.get(call.span.clone()).is_some(), "{call:?}");
                    assert!(!call.name.contains("ghost"), "{call:?}");
                }
            }
            assert!(file.failures.is_empty(), "{src}: {:?}", file.failures);
        }
    }
}
