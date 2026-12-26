//! Which paths of a Bash script built from the directory the script lives
//! in, such as `"$here/b.sh"` or `"$(dirname "$0")/b.sh"`, still name a file
//! beside it where they are used.
//!
//! One pass over the syntax tree lists the script's events in flow order,
//! each with the scope it runs in. One evaluator decides every such path
//! from those events alone. What a sourced file does is known only once
//! every file is parsed, so each path keeps the `source` commands that may
//! run before it, with what each must leave alone, for the resolver.
use super::module_sites::literal;
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

/// Where a shell path resolves from.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum Base {
    /// Beside the calling file, then under the repository root.
    #[default]
    Caller,
    /// Beside the calling file and nowhere else: `path` under the script's
    /// own directory, when `Shell::sites[site]` holds that directory.
    OwnDir { path: String, site: usize },
}

/// What the own-directory analysis of one shell file found.
#[derive(Debug, Default)]
pub(crate) struct Shell {
    /// Each path under the script's own directory, by `Base::OwnDir::site`.
    pub sites: Vec<Site>,
    /// Each `source` or `.`, in flow order.
    pub sources: Vec<Sourced>,
    /// What running this file does to a shell that sources it.
    pub effects: Effects,
}

/// One path under the script's own directory.
#[derive(Debug, Default, Clone)]
pub(crate) struct Site {
    /// The file alone keeps the directory there.
    pub trusted: bool,
    /// The `source` commands that may run before it, by index into
    /// `Shell::sources`, with what each must leave alone.
    pub guard: Vec<(usize, Need)>,
    /// Built from `$0`, which in a file that is itself sourced names the
    /// script that sourced it.
    pub zero: bool,
}

/// What a sourced file must leave alone for a path to keep its directory.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Need {
    /// The variable the path reads.
    pub name: Option<String>,
    /// The working directory, which a relative directory depends on.
    pub place: bool,
}

/// One `source` or `.`: the file it runs, when that is a static path.
#[derive(Debug)]
pub(crate) struct Sourced {
    pub target: Option<(String, Base)>,
    pub zero: bool,
}

/// What a file may do to the shell that sources it.
#[derive(Debug, Default)]
pub(crate) struct Effects {
    /// `eval`, a computed command name or a write to a computed name.
    pub opaque: bool,
    /// A function named `dirname`, `pwd` or `cd`.
    pub redefines: bool,
    /// A `cd`, `pushd` or `popd` outside a child shell.
    pub moves: bool,
    /// Every variable it assigns, declares or unsets.
    pub names: HashSet<String>,
    /// Every function and alias it defines: a command of that name runs
    /// it instead.
    pub defines: HashSet<String>,
}

/// The analysis of one file: its `Shell`, and where its paths are.
pub(super) struct Analysis {
    pub shell: Shell,
    // Each path under the script's own directory, by the start of its word:
    // the path below the directory, and its site.
    paths: HashMap<usize, (String, usize)>,
}

impl Analysis {
    /// The path below the script's own directory that `word` names, and
    /// its site, unless the file alone already rules out that it holds the
    /// directory.
    pub(super) fn path(&self, word: Node) -> Option<(String, usize)> {
        let (path, site) = self.paths.get(&word.start())?;
        self.shell.sites[*site]
            .trusted
            .then(|| (path.clone(), *site))
    }
}

/// The interpreters that run a script file named by their first argument,
/// with the language that file must be in. `None` for `bash` and `sh`: their
/// script is in the caller's own language.
pub(super) fn interpreter(command: &str) -> Option<Option<&'static str>> {
    Some(match command {
        "bash" | "sh" => None,
        "python" | "python2" | "python3" => Some("Python"),
        "node" | "nodejs" => Some("JavaScript"),
        "ruby" => Some("Ruby"),
        _ => return None,
    })
}

pub(super) fn analyze(root: Node, src: &str) -> Analysis {
    let events = Events::collect(root, src);
    let sites = events.evaluate();
    let sources = (events.sources.iter())
        .map(|target| Sourced {
            zero: match target {
                Some((_, Base::OwnDir { site, .. })) => sites[*site].zero,
                _ => false,
            },
            target: target.clone(),
        })
        .collect();
    Analysis {
        shell: Shell {
            sites,
            sources,
            effects: events.effects(),
        },
        paths: events.paths,
    }
}

// The script's own directory as a form computes it.
#[derive(Debug, Clone, Copy, Default)]
struct Form {
    // `$(cd "$(dirname "$0")" && pwd)` is absolute; `$(dirname "$0")` is
    // relative to the working directory where it runs.
    absolute: bool,
    // Built from `$0` rather than `BASH_SOURCE`.
    zero: bool,
}

// Where an event runs.
#[derive(Debug, Clone, Default)]
struct Scope {
    // The innermost function body.
    function: Option<Range<usize>>,
    // The innermost child shell: a subshell, a substitution, a pipeline
    // stage or a command that `&` sends to the background.
    confine: Option<Range<usize>>,
    // The innermost part that may not run: a branch of `if` or `case`, the
    // right side of `&&` or `||`, or a loop.
    branch: Option<Range<usize>>,
    // Trap code, which runs at any point from its `trap` on.
    onward: bool,
}

#[derive(Debug)]
enum Kind {
    // An assignment or declaration whose value is an own-directory form.
    // `reach`: where the value is visible; `value`: the form itself.
    Capture {
        name: String,
        form: Form,
        reach: Range<usize>,
        value: Range<usize>,
    },
    // Any other assignment, a declaration that changes the value, or a
    // name-taking builtin on the name.
    Write {
        name: String,
    },
    // `unset`, or in a function a declaration without a value, which starts
    // an empty variable visible in `reach`.
    Unset {
        name: String,
        local: bool,
        reach: Range<usize>,
    },
    // An expansion, or a declaration that keeps the value: `site` when it
    // starts a command path, `freezes` for a declaration that makes the name
    // read-only.
    Read {
        name: String,
        site: Option<usize>,
        freezes: bool,
    },
    // An own-directory form written directly in a command path.
    Direct {
        form: Form,
        site: usize,
        value: Range<usize>,
    },
    // `cd`, `pushd` or `popd`.
    Move,
    // `source` or `.`: the nth of these is the file's nth source.
    Source,
    // `eval`, a computed command name, or a write to a computed name.
    Opaque,
    // A function named `dirname`, `pwd` or `cd`.
    Redefine,
}

#[derive(Debug)]
struct Event {
    at: usize,
    end: usize,
    scope: Scope,
    kind: Kind,
}

#[derive(Default)]
struct Events {
    list: Vec<Event>,
    // Each function body, with the function's name.
    functions: Vec<(Range<usize>, String)>,
    // Each command by its name, which calls a function of that name: where
    // and in what scope.
    calls: Vec<(String, usize, Scope)>,
    // Each other literal word, such as an argument or a value: a function
    // it names may run at any point from there on.
    uses: Vec<(String, usize, Scope)>,
    defines: HashSet<String>,
    // The names `alias` defines, which replace commands only with
    // `shopt -s expand_aliases`, and whether the file sets it.
    aliases: Vec<String>,
    expands: bool,
    loops: Vec<Range<usize>>,
    sources: Vec<Option<(String, Base)>>,
    paths: HashMap<usize, (String, usize)>,
    sites: usize,
}

// One assignment, for arithmetic that may evaluate its value later: the
// name, its event span and scope, the text of its value outside expansions,
// and the variables the value expands.
struct Value {
    name: String,
    span: Range<usize>,
    scope: Scope,
    text: Vec<String>,
    reads: Vec<String>,
}

// The head of an own-directory path: a variable, or a form written in place.
enum Head {
    Variable(Node),
    Form(Form, Range<usize>),
}

impl Events {
    fn push(&mut self, span: Range<usize>, scope: &Scope, kind: Kind) {
        self.list.push(Event {
            at: span.start,
            end: span.end,
            scope: scope.clone(),
            kind,
        });
    }

    fn collect(root: Node, src: &str) -> Self {
        let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
        let mut ev = Self::default();
        // Variable names an enclosing node has already accounted for.
        let mut claimed = HashSet::<usize>::new();
        // Names declared local so far, by the start of their function.
        let mut locals = HashSet::<(usize, String)>::new();
        // The assignments of a declaration, by position: whether the
        // declaration keeps the value as assigned and, if so, whether it is
        // local to its function.
        let mut declared = HashMap::<usize, Option<bool>>::new();
        // Variables arithmetic evaluates, whose values are arithmetic too.
        let mut arithmetic = HashSet::<String>::new();
        let mut values = Vec::<Value>::new();
        // `cond`: inside `[[ ]]`.
        let mut stack = vec![(root, root, Scope::default(), false, false, 0)];
        while let Some((n, parent, scope, arith, cond, depth)) = stack.pop() {
            if depth >= LIMIT {
                continue;
            }
            let span = n.start()..n.end();
            let function = match n.ty() {
                b"function_definition" => Some(span.clone()),
                _ => scope.function.clone(),
            };
            // Each of these runs in a child shell, whose effects stay there.
            let inner = matches!(
                n.ty(),
                b"subshell" | b"command_substitution" | b"process_substitution"
            );
            let all = n.all_children();
            let background: HashSet<usize> = all
                .windows(2)
                .filter(|p| p[1].ty() == b"&")
                .map(|p| p[0].start())
                .collect();
            let opener = all.first().map(|t| t.ty());
            // Inside `$(( ))`, `(( ))` or a `for (( ))` header, names are
            // arithmetic operands.
            let arith = match n.ty() {
                b"arithmetic_expansion" | b"c_style_for_statement" => true,
                b"test_command" if opener == Some(b"((") => true,
                b"command_substitution" | b"do_group" | b"compound_statement" => false,
                _ => arith,
            };
            let cond = match n.ty() {
                b"test_command" => opener == Some(b"[["),
                b"command_substitution" => false,
                _ => cond,
            };
            // `[[ a -lt b ]]` evaluates both operands as arithmetic.
            let compares = cond
                && n.ty() == b"binary_expression"
                && all.iter().any(|c| {
                    c.ty() == b"test_operator"
                        && matches!(text(*c), "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge")
                });
            // The offset and length of `${x:off:len}` are arithmetic.
            let mut offset = false;
            let mut offsets = HashSet::new();
            if n.ty() == b"expansion" {
                for c in &all {
                    if offset {
                        offsets.insert(c.start());
                    }
                    offset |= c.ty() == b":";
                }
            }
            for child in n.children().into_iter().rev() {
                let confine = if inner {
                    Some(span.clone())
                } else if n.ty() == b"pipeline" || background.contains(&child.start()) {
                    Some(child.start()..child.end())
                } else {
                    scope.confine.clone()
                };
                let scope = Scope {
                    function: function.clone(),
                    confine,
                    branch: narrower(scope.branch.clone(), branch(n, child)),
                    onward: false,
                };
                // The index of a subscript is arithmetic.
                let index = n.ty() == b"subscript"
                    && n.field(b"name").is_none_or(|v| v.start() != child.start());
                let arith = arith || compares || index || offsets.contains(&child.start());
                stack.push((child, n, scope, arith, cond, depth + 1));
            }
            let whole = 0..src.len();
            match n.ty() {
                b"function_definition" => {
                    let name = n.field(b"name").and_then(|c| unquoted(c, src));
                    if matches!(name.as_deref(), Some("dirname" | "pwd" | "cd")) {
                        ev.push(span.clone(), &scope, Kind::Redefine);
                    }
                    ev.defines.extend(name.clone());
                    ev.functions.push((span, name.unwrap_or_default()));
                }
                // Arithmetic text the grammar leaves as words, such as the
                // `here++` of `(( here++ ))`: each name in it may be assigned.
                b"word" if arith => {
                    for name in operands(text(n)) {
                        arithmetic.insert(name.to_owned());
                        let kind = Kind::Write { name: name.into() };
                        ev.push(span.clone(), &scope, kind);
                    }
                }
                // There an expansion may name the variable it assigns:
                // `(( $name++ ))`.
                b"test_command" if arith => {
                    let mut parts = vec![];
                    for c in n.children() {
                        flatten(c, &mut parts);
                    }
                    if parts.iter().any(|p| {
                        matches!(
                            p.ty(),
                            b"simple_expansion" | b"expansion" | b"command_substitution"
                        )
                    }) {
                        ev.push(span, &scope, Kind::Opaque);
                    }
                }
                b"while_statement" | b"for_statement" | b"c_style_for_statement" => {
                    ev.loops.push(span.clone());
                    // The variable of `for` and `select`.
                    if let Some(v) = n.field(b"variable") {
                        claimed.insert(v.start());
                        let name = text(v).to_owned();
                        ev.push(v.start()..v.end(), &scope, Kind::Write { name });
                    }
                }
                b"simple_expansion" | b"expansion" => {
                    // `${here:=x}` and `${here=x}` assign a default.
                    // In arithmetic, so is any use of the name.
                    let assigns =
                        arith || (n.all_children().iter()).any(|c| matches!(c.ty(), b"=" | b":="));
                    for c in n.children() {
                        if offsets.contains(&c.start()) {
                            continue;
                        }
                        let c = match c.ty() {
                            b"subscript" => c.field(b"name"),
                            _ => Some(c),
                        };
                        let Some(v) = c.filter(|c| c.ty() == b"variable_name") else {
                            continue;
                        };
                        let name = text(v).to_owned();
                        if arith {
                            arithmetic.insert(name.clone());
                        }
                        if !claimed.insert(v.start()) {
                            continue;
                        }
                        let kind = match assigns {
                            true => Kind::Write { name },
                            false => Kind::Read {
                                name,
                                site: None,
                                freezes: false,
                            },
                        };
                        ev.push(span.clone(), &scope, kind);
                    }
                }
                // Any other name is an arithmetic operand, which arithmetic
                // may assign.
                b"variable_name" if !claimed.contains(&n.start()) => {
                    let name = text(n).to_owned();
                    arithmetic.insert(name.clone());
                    ev.push(span, &scope, Kind::Write { name });
                }
                // `(( $name = 1 ))` assigns the name a variable holds.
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
                    if assigns
                        && target.is_some_and(|t| {
                            !matches!(t.ty(), b"variable_name" | b"subscript") && !fixed(t, src)
                        })
                    {
                        ev.push(span, &scope, Kind::Opaque);
                    }
                }
                b"declaration_command" => {
                    let keyword = all.first().map(|k| k.ty()).unwrap_or_default();
                    let scoped = matches!(keyword, b"local" | b"declare" | b"typeset");
                    // `declare -f` and `-F` name functions and change no
                    // variable.
                    let words = n.children();
                    if scoped
                        && words.iter().any(|c| {
                            unquoted(*c, src).is_some_and(|w| {
                                w.len() > 1
                                    && w.starts_with(['-', '+'])
                                    && w[1..].contains(['f', 'F'])
                            })
                        })
                    {
                        claimed.extend(
                            (words.iter())
                                .filter(|c| c.ty() == b"variable_name")
                                .map(|c| c.start()),
                        );
                        continue;
                    }
                    // Only `-r` and `-x` keep a value as it is assigned: `-g`
                    // writes from a function, `-i`, `-l` and `-u` change what
                    // is stored, `-a` and `-A` make an array.
                    let mut keeps = true;
                    let mut readonly = keyword == b"readonly";
                    for c in n.children() {
                        match c.ty() {
                            b"word" => {
                                let Some(flag) =
                                    unquoted(c, src).filter(|w| w.starts_with(['-', '+']))
                                else {
                                    continue;
                                };
                                let letters = flag.strip_prefix('-').unwrap_or_default();
                                keeps &= !letters.is_empty()
                                    && letters.chars().all(|l| matches!(l, 'r' | 'x'));
                                readonly |= letters.contains('r');
                                // A nameref writes whatever variable it names.
                                if scoped && letters.contains('n') {
                                    ev.push(span.clone(), &scope, Kind::Opaque);
                                }
                            }
                            b"variable_name" | b"variable_assignment" => {}
                            // `declare "$name=x"` writes a computed name.
                            _ => ev.push(span.clone(), &scope, Kind::Opaque),
                        }
                    }
                    // `local` outside a function fails.
                    let keeps = keeps && !(keyword == b"local" && scope.function.is_none());
                    let local = scoped && scope.function.is_some();
                    for c in n.children() {
                        let (v, valued) = match c.ty() {
                            b"variable_assignment" => (c.field(b"name"), true),
                            b"variable_name" => (Some(c), false),
                            _ => continue,
                        };
                        let Some(v) = v.filter(|v| v.ty() == b"variable_name") else {
                            continue;
                        };
                        let name = text(v).to_owned();
                        if readonly && keeps {
                            let freeze = Kind::Read {
                                name: name.clone(),
                                site: None,
                                freezes: true,
                            };
                            ev.push(span.clone(), &scope, freeze);
                        }
                        if valued {
                            declared.insert(c.start(), keeps.then_some(local));
                            continue;
                        }
                        claimed.insert(v.start());
                        let at = v.start()..v.end();
                        if !keeps {
                            ev.push(at, &scope, Kind::Write { name });
                        } else if local {
                            // `local here` starts an empty variable there.
                            if let Some(f) = &scope.function {
                                locals.insert((f.start, name.clone()));
                            }
                            let reach = narrower(scope.confine.clone(), scope.function.clone());
                            let reach = reach.unwrap_or(whole.clone());
                            let kind = Kind::Unset {
                                name,
                                local: true,
                                reach,
                            };
                            ev.push(at, &scope, kind);
                        } else if !readonly {
                            // `export here` keeps the value: a read.
                            let kind = Kind::Read {
                                name,
                                site: None,
                                freezes: false,
                            };
                            ev.push(at, &scope, kind);
                        }
                    }
                }
                b"variable_assignment" => {
                    let Some(v) = n.field(b"name") else {
                        continue;
                    };
                    match v.ty() {
                        b"variable_name" => {}
                        // `here[0]=x` writes `$here` too.
                        b"subscript" => {
                            if let Some(v) = v.field(b"name") {
                                claimed.insert(v.start());
                                let name = text(v).to_owned();
                                ev.push(span, &scope, Kind::Write { name });
                            }
                            continue;
                        }
                        _ => {
                            ev.push(span, &scope, Kind::Opaque);
                            continue;
                        }
                    }
                    claimed.insert(v.start());
                    let name = text(v).to_owned();
                    let value = n.field(b"value");
                    // `on_exit=cleanup` may name a function to run later.
                    if let Some(word) = value.and_then(|v| unquoted(v, src)) {
                        ev.uses.push((word, n.start(), scope.clone()));
                    }
                    if let Some(value) = value {
                        let (text, reads) = value_parts(value, src);
                        values.push(Value {
                            name: name.clone(),
                            span: span.clone(),
                            scope: scope.clone(),
                            text,
                            reads,
                        });
                    }
                    // A prefix such as `here=x cmd` sets the variable for
                    // that command only.
                    let keeps = match parent.ty() {
                        b"declaration_command" => declared.get(&n.start()).copied().flatten(),
                        b"command" => None,
                        _ => Some(false),
                    };
                    let plain = n.all_children().iter().any(|c| c.ty() == b"=");
                    let form = value.and_then(|v| own_dir(v, src).map(|f| (f, v)));
                    let (Some(local), Some((form, value))) = (keeps.filter(|_| plain), form) else {
                        ev.push(span, &scope, Kind::Write { name });
                        continue;
                    };
                    let function = scope.function.as_ref();
                    let local = local
                        || function.is_some_and(|f| locals.contains(&(f.start, name.clone())));
                    if let Some(f) = function.filter(|_| local) {
                        locals.insert((f.start, name.clone()));
                    }
                    let reach = narrower(
                        narrower(
                            scope.confine.clone(),
                            scope.function.clone().filter(|_| local),
                        ),
                        scope.branch.clone(),
                    );
                    let kind = Kind::Capture {
                        name,
                        form,
                        reach: reach.unwrap_or(whole),
                        value: value.start()..value.end(),
                    };
                    ev.push(span, &scope, kind);
                }
                b"unset_command" => {
                    let words = n.children();
                    let functions = words
                        .iter()
                        .any(|w| unquoted(*w, src).is_some_and(|w| w == "-f"));
                    for c in words {
                        let name = match c.ty() {
                            b"variable_name" => {
                                claimed.insert(c.start());
                                text(c).to_owned()
                            }
                            _ => match unquoted(c, src) {
                                Some(w) if w.starts_with('-') => continue,
                                Some(w) => w,
                                None => {
                                    ev.push(span.clone(), &scope, Kind::Opaque);
                                    continue;
                                }
                            },
                        };
                        if !functions {
                            let kind = Kind::Unset {
                                name,
                                local: false,
                                reach: whole.clone(),
                            };
                            ev.push(span.clone(), &scope, kind);
                        }
                    }
                }
                b"command" => {
                    if let Some(cmd) = n.field(b"name") {
                        ev.site(cmd, src, &scope, &mut claimed);
                        let runs = literal(text(cmd)).is_some_and(|c| {
                            matches!(c, "source" | ".") || interpreter(c).is_some()
                        });
                        if let Some(arg) = n.field(b"argument").filter(|_| runs) {
                            ev.site(arg, src, &scope, &mut claimed);
                        }
                        let called = unquoted(unwrap(cmd, b"command_name"), src);
                        // `trap` reads its own code.
                        if called.as_deref() != Some("trap") {
                            for arg in arguments(n) {
                                if let Some(word) = unquoted(arg, src) {
                                    ev.uses.push((word, arg.start(), scope.clone()));
                                }
                            }
                        }
                        if let Some(called) = called {
                            ev.calls.push((called, n.start(), scope.clone()));
                        }
                    }
                    // `command -v x` runs nothing.
                    let Some((name, args)) = command_words(n, src) else {
                        continue;
                    };
                    let Some(name) = name else {
                        // A computed name may run any command, `eval` too,
                        // unless a `/` in it makes it a file. Arithmetic such
                        // as `(( x > 3 ))` runs none.
                        let arithmetic = |c: Node| {
                            let c = unwrap(c, b"command_name");
                            let open = c.all_children().first().map(|t| t.ty());
                            c.ty() == b"arithmetic_expansion" && open == Some(b"((")
                        };
                        if n.field(b"name")
                            .is_some_and(|c| !runs_file(c, src) && !arithmetic(c))
                        {
                            ev.push(span, &scope, Kind::Opaque);
                        }
                        continue;
                    };
                    // `source` or `.` fed a here-document or a here-string
                    // runs its text in this shell, like `eval`.
                    let fed = |r: Node| {
                        r.children()
                            .iter()
                            .any(|c| matches!(c.ty(), b"heredoc_redirect" | b"herestring_redirect"))
                    };
                    let fed = fed(n) || (parent.ty() == b"redirected_statement" && fed(parent));
                    ev.command(&name, &args, fed, span, &scope, src, &mut arithmetic);
                }
                _ => {}
            }
        }
        // A value that arithmetic evaluates is arithmetic too, so the names
        // in it are operands, which it may assign: `e='here = 1'; : $((e))`.
        let mut done = vec![false; values.len()];
        let mut changed = true;
        while changed {
            changed = false;
            for (value, done) in values.iter().zip(&mut done) {
                if *done || !arithmetic.contains(&value.name) {
                    continue;
                }
                *done = true;
                changed = true;
                for name in value.text.iter().flat_map(|t| operands(t)) {
                    arithmetic.insert(name.to_owned());
                    let kind = Kind::Write { name: name.into() };
                    ev.push(value.span.clone(), &value.scope, kind);
                }
                arithmetic.extend(value.reads.iter().cloned());
            }
        }
        ev.list.sort_by_key(|e| e.at);
        let aliases = std::mem::take(&mut ev.aliases);
        if ev.expands {
            ev.defines.extend(aliases);
        }
        ev
    }

    // An own-directory path in `word`: its site, and the event of its head.
    fn site(&mut self, word: Node, src: &str, scope: &Scope, claimed: &mut HashSet<usize>) {
        let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
        let Some((head, path)) = own_path(word, src) else {
            return;
        };
        let site = self.sites;
        self.sites += 1;
        self.paths.insert(word.start(), (path, site));
        let span = word.start()..word.end();
        let kind = match head {
            Head::Variable(v) => {
                claimed.insert(v.start());
                Kind::Read {
                    name: text(v).to_owned(),
                    site: Some(site),
                    freezes: false,
                }
            }
            Head::Form(form, value) => Kind::Direct { form, site, value },
        };
        self.push(span, scope, kind);
    }

    // The events of shell code given as text, such as the code of a trap,
    // when it parses.
    fn parse(code: &str) -> Option<Self> {
        let tree = Parser::new(unsafe { tree_sitter_bash() }).parse(code.as_bytes())?;
        let root = unsafe { ts_tree_root_node(tree.0) };
        (!root.has_error()).then(|| Self::collect(root, code))
    }

    // The code of the trap the command at `span` sets: each of its events
    // may run at any point from there on, and so may each function it names.
    fn adopt(&mut self, code: Events, span: Range<usize>, scope: &Scope) {
        let scope = Scope {
            onward: true,
            ..scope.clone()
        };
        for e in code.list {
            // Its paths are no paths of this file, and what it assigns is
            // assigned at an unknown point.
            let kind = match e.kind {
                Kind::Capture { name, .. } => Kind::Write { name },
                Kind::Unset { name, .. } => Kind::Unset {
                    name,
                    local: false,
                    reach: 0..usize::MAX,
                },
                Kind::Read { name, freezes, .. } => Kind::Read {
                    name,
                    site: None,
                    freezes,
                },
                Kind::Direct { .. } => continue,
                Kind::Source => {
                    self.sources.push(None);
                    Kind::Source
                }
                kind => kind,
            };
            self.push(span.clone(), &scope, kind);
        }
        for (name, ..) in code.calls.into_iter().chain(code.uses) {
            self.uses.push((name, span.start, scope.clone()));
        }
        self.defines.extend(code.defines);
    }

    // The events of a command, by its name after `builtin` and `command`.
    #[allow(clippy::too_many_arguments)]
    fn command(
        &mut self,
        name: &str,
        args: &[Node],
        fed: bool,
        span: Range<usize>,
        scope: &Scope,
        src: &str,
        arithmetic: &mut HashSet<String>,
    ) {
        let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
        // A name an argument gives a builtin that stores into it.
        let mut writes = Vec::<String>::new();
        let mut opaque = false;
        let name_in = |word: &str, writes: &mut Vec<String>| {
            let end = word.find(|c: char| !name_char(c)).unwrap_or(word.len());
            if word[..end].starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                writes.push(word[..end].to_owned());
            }
        };
        match name {
            "eval" => opaque = true,
            "source" | "." if fed => opaque = true,
            "source" | "." => {
                let target = args.first().and_then(|a| {
                    let spec = text(*a);
                    match literal(spec) {
                        Some(spec) => Some((spec.to_owned(), Base::Caller)),
                        None => self.paths.get(&a.start()).map(|(path, site)| {
                            let base = Base::OwnDir {
                                path: path.clone(),
                                site: *site,
                            };
                            (spec.to_owned(), base)
                        }),
                    }
                });
                self.sources.push(target);
                self.push(span.clone(), scope, Kind::Source);
            }
            "cd" | "pushd" | "popd" => self.push(span.clone(), scope, Kind::Move),
            // Its operands, and the value of `-a`; the values of its other
            // options are text.
            "read" => {
                let mut rest = args.iter();
                while let Some(arg) = rest.next() {
                    let Some(word) =
                        unquoted(*arg, src).filter(|w| w.len() > 1 && w.starts_with('-'))
                    else {
                        match unquoted(*arg, src) {
                            Some(word) => name_in(&word, &mut writes),
                            None => opaque = true,
                        }
                        continue;
                    };
                    for (i, letter) in word.char_indices().skip(1) {
                        if !"adinNptu".contains(letter) {
                            continue;
                        }
                        let attached = &word[i + 1..];
                        if letter == 'a' && !attached.is_empty() {
                            name_in(attached, &mut writes);
                        } else if attached.is_empty() {
                            let value = rest.next();
                            if letter == 'a' {
                                match value.and_then(|v| unquoted(*v, src)) {
                                    Some(word) => name_in(&word, &mut writes),
                                    None => opaque |= value.is_some(),
                                }
                            }
                        }
                        break;
                    }
                }
            }
            "printf" | "wait" => {
                let letter = if name == "printf" { 'v' } else { 'p' };
                let mut rest = args.iter();
                while let Some(arg) = rest.next() {
                    // The option letters lead the word, before any expansion.
                    let mut parts = vec![];
                    flatten(*arg, &mut parts);
                    let lead: String = parts.iter().map_while(|p| unquoted(*p, src)).collect();
                    let Some(flags) = lead.strip_prefix('-').filter(|f| !f.starts_with('-')) else {
                        break;
                    };
                    let letters: String = flags
                        .chars()
                        .take_while(char::is_ascii_alphabetic)
                        .collect();
                    let Some(at) = letters.find(letter) else {
                        continue;
                    };
                    // `-v"$name"` stores into a computed name.
                    let Some(word) = unquoted(*arg, src) else {
                        opaque = true;
                        break;
                    };
                    let attached = &word[1 + at + letter.len_utf8()..];
                    if attached.is_empty() {
                        match rest.next().map(|v| unquoted(*v, src)) {
                            Some(Some(word)) => name_in(&word, &mut writes),
                            Some(None) => opaque = true,
                            None => {}
                        }
                    } else {
                        name_in(attached, &mut writes);
                    }
                    break;
                }
            }
            "getopts" => match args.get(1).map(|a| unquoted(*a, src)) {
                Some(Some(word)) => name_in(&word, &mut writes),
                Some(None) => opaque = true,
                None => {}
            },
            // The array an operand names; the values of its options are text.
            "mapfile" | "readarray" => {
                let mut rest = args.iter();
                while let Some(arg) = rest.next() {
                    match unquoted(*arg, src) {
                        Some(word) if word.len() > 1 && word.starts_with('-') => {
                            let letter = word.chars().last().unwrap_or('-');
                            if "dnOsuCc".contains(letter) {
                                rest.next();
                            }
                        }
                        Some(word) => name_in(&word, &mut writes),
                        None => opaque = true,
                    }
                }
            }
            // Arithmetic text, whose operands it may assign.
            "let" => {
                for arg in args {
                    match unquoted(*arg, src) {
                        Some(word) => {
                            for name in operands(&word) {
                                arithmetic.insert(name.to_owned());
                                writes.push(name.to_owned());
                            }
                        }
                        None => opaque = true,
                    }
                }
            }
            // A declaration or `unset` reached through `builtin` or
            // `command`: each name it takes is written.
            "export" | "readonly" | "declare" | "typeset" | "local" | "unset" => {
                let scoped = matches!(name, "declare" | "typeset" | "local");
                for arg in args {
                    let Some(word) = unquoted(*arg, src) else {
                        opaque = true;
                        continue;
                    };
                    if word.starts_with(['-', '+']) {
                        opaque |= scoped && word.starts_with('-') && word.contains('n');
                        continue;
                    }
                    name_in(&word, &mut writes);
                }
            }
            // A computed command they run is not known, unless a `/` in it
            // makes it a file.
            "exec" | "env" | "nohup" | "sudo" | "xargs" => {
                opaque |= wrapped(name, args, src)
                    .is_some_and(|c| unquoted(*c, src).is_none() && !runs_file(*c, src));
            }
            // `trap CODE SIGNAL...` runs its code whenever a signal arrives,
            // `DEBUG` before every command: at any point from here on. Code
            // that is text is read like a function body, and code that is
            // computed is unknown, like `eval`. Code for `EXIT` alone runs
            // after every path in the file.
            "trap" => {
                let words: Vec<_> = args.iter().map(|a| unquoted(*a, src)).collect();
                let start = (words.iter())
                    .position(|w| {
                        !w.as_deref()
                            .is_some_and(|w| w.starts_with('-') && w.len() > 1)
                    })
                    .unwrap_or(words.len());
                let (code, signals) = match &words[start..] {
                    [code, signals @ ..] if !signals.is_empty() => (code, signals),
                    _ => (&None, &[][..]),
                };
                let reset = code.as_deref().is_some_and(|c| c.is_empty() || c == "-");
                let at_exit = signals.iter().all(|s| {
                    s.as_deref().is_some_and(|s| {
                        matches!(s.to_ascii_uppercase().as_str(), "EXIT" | "SIGEXIT" | "0")
                    })
                });
                if !signals.is_empty() && !reset && !at_exit {
                    match code.as_deref().and_then(Events::parse) {
                        Some(code) => self.adopt(code, span.clone(), scope),
                        None => opaque = true,
                    }
                }
            }
            // `shopt -s lastpipe` runs the last stage of a pipeline in this
            // shell, which the scopes here take for a child shell.
            "shopt" => {
                let words: Vec<_> = args.iter().map(|a| unquoted(*a, src)).collect();
                let set = words.iter().any(|w| w.as_deref() == Some("-s"));
                opaque |=
                    set && (words.iter()).any(|w| w.is_none() || w.as_deref() == Some("lastpipe"));
                // Aliases replace commands only once a script expands them.
                self.expands |=
                    set && (words.iter()).any(|w| w.as_deref() == Some("expand_aliases"));
            }
            // Text these run as code later: computed when it starts with an
            // expansion, and otherwise any name in it may be assigned.
            "alias" | "bind" | "complete" | "compgen" => {
                for arg in args {
                    let mut parts = vec![];
                    flatten(*arg, &mut parts);
                    let computed = parts.first().is_some_and(|p| {
                        matches!(
                            p.ty(),
                            b"simple_expansion" | b"expansion" | b"command_substitution"
                        )
                    });
                    opaque |= computed;
                    for word in parts.iter().filter_map(|p| unquoted(*p, src)) {
                        writes.extend(operands(&word).map(String::from));
                    }
                    // `alias g='cd /tmp'` defines a command of that name, whose
                    // text runs like trap code wherever it is used. Text that is
                    // computed or does not parse is unknown code.
                    let defined = unquoted(*arg, src).filter(|_| name == "alias");
                    if let Some((alias, code)) = defined.as_deref().and_then(|w| w.split_once('='))
                    {
                        self.aliases.push(alias.to_owned());
                        match Events::parse(code) {
                            Some(code) => self.adopt(code, span.clone(), scope),
                            None => opaque = true,
                        }
                    } else if name == "alias" && defined.is_none() && text(*arg).contains('=') {
                        opaque = true;
                    }
                }
            }
            "coproc" if args.len() > 1 => {
                if let Some(word) = unquoted(args[0], src) {
                    name_in(&word, &mut writes);
                }
            }
            _ => {}
        }
        if opaque {
            self.push(span.clone(), scope, Kind::Opaque);
        }
        for name in writes {
            self.push(span.clone(), scope, Kind::Write { name });
        }
    }

    // Whether the shell may have changed directory before `q`: after a
    // `cd`, `pushd` or `popd` whose child shell, if it is in one, holds
    // `q`, and that is not part of the form at `skip`.
    fn moved(&self, flow: &Flow, q: &Instance, skip: &Range<usize>) -> bool {
        (self.list.iter().zip(&flow.of)).any(|(m, of)| {
            matches!(m.kind, Kind::Move)
                && !skip.contains(&m.at)
                && of.iter().any(|i| i.holds(q) && flow.before(i, q, true))
        })
    }

    // The `source` commands that may run before `q`, which starts at `at`:
    // every one before it, and every one later in a loop around it.
    fn sources_before(&self, flow: &Flow, q: &Instance, at: usize) -> Vec<usize> {
        (self.list.iter().zip(&flow.of))
            .filter(|(e, _)| matches!(e.kind, Kind::Source))
            .enumerate()
            .filter(|(_, (s, of))| {
                !(s.at..s.end).contains(&at) && of.iter().any(|i| flow.before(i, q, true))
            })
            .map(|(i, _)| i)
            .collect()
    }

    // Whether `eval`, a computed command, or a redefined `dirname`, `pwd`
    // or `cd` may run while `q` may: then no form computes what it seems to.
    fn blocked(&self, flow: &Flow, q: &Instance) -> bool {
        (self.list.iter().zip(&flow.of)).any(|(e, of)| {
            matches!(e.kind, Kind::Opaque | Kind::Redefine) && of.iter().any(|i| i.runs_with(q))
        })
    }

    // Each site, decided from the events alone at each point where it may
    // run.
    fn evaluate(&self) -> Vec<Site> {
        let flow = Flow::new(self);
        let mut sites = vec![Site::default(); self.sites];
        for e in &self.list {
            match &e.kind {
                Kind::Read {
                    name,
                    site: Some(site),
                    ..
                } => sites[*site] = self.read(&flow, name, e),
                Kind::Direct { form, site, value } => {
                    let mut guard = BTreeSet::new();
                    let mut trusted = true;
                    for q in flow.places(value.start, &e.scope) {
                        guard.extend(self.sources_before(&flow, &q, value.start));
                        trusted &= !self.blocked(&flow, &q) && !self.moved(&flow, &q, value);
                    }
                    let need = Need {
                        name: None,
                        place: true,
                    };
                    sites[*site] = Site {
                        trusted,
                        guard: guard.into_iter().map(|i| (i, need.clone())).collect(),
                        zero: form.zero,
                    };
                }
                _ => {}
            }
        }
        sites
    }

    // A read of `name` by the site event `e`, which starts a command path.
    // It holds the directory when every event on the name is an
    // own-directory capture or a read, and at each point where the read may
    // run a capture reaches it, and no capture is evaluated after the shell
    // moved, nor read after it moved when it is relative.
    fn read(&self, flow: &Flow, name: &str, e: &Event) -> Site {
        let at = e.at;
        let queries = flow.places(at, &e.scope);
        let on_name = || {
            (self.list.iter().zip(&flow.of)).filter(move |(e, _)| match &e.kind {
                Kind::Capture { name: n, .. }
                | Kind::Write { name: n }
                | Kind::Unset { name: n, .. }
                | Kind::Read { name: n, .. } => n == name,
                _ => false,
            })
        };
        let captures: Vec<_> = on_name()
            .filter_map(|(e, of)| match &e.kind {
                Kind::Capture {
                    form, reach, value, ..
                } => Some((e, of, *form, reach, value)),
                _ => None,
            })
            .collect();
        let relative = captures.iter().any(|(_, _, form, ..)| !form.absolute);
        let mut guard = BTreeMap::<usize, Need>::new();
        for q in &queries {
            for i in self.sources_before(flow, q, at) {
                let need = Need {
                    name: Some(name.to_owned()),
                    place: relative,
                };
                guard.insert(i, need);
            }
        }
        for (c, _, _, _, value) in &captures {
            for v in flow.places(value.start, &c.scope) {
                for i in self.sources_before(flow, &v, value.start) {
                    (guard.entry(i))
                        .or_insert(Need {
                            name: None,
                            place: true,
                        })
                        .place = true;
                }
            }
        }
        let site = |trusted| Site {
            trusted,
            guard: guard.clone().into_iter().collect(),
            zero: captures.iter().any(|(_, _, form, ..)| form.zero),
        };
        // The shell assigns some names itself.
        if shell_written(name) || queries.iter().any(|q| self.blocked(flow, q)) {
            return site(false);
        }
        // Allowed: captures, reads, and a valueless `local` in a function.
        if on_name().any(|(w, of)| {
            matches!(
                w.kind,
                Kind::Write { .. } | Kind::Unset { local: false, .. }
            ) && of.iter().any(|i| queries.iter().any(|q| i.runs_with(q)))
        }) {
            return site(false);
        }
        // An assignment after a name became read-only fails.
        let mut frozen = on_name()
            .map(|(f, _)| f)
            .filter(|f| matches!(f.kind, Kind::Read { freezes: true, .. }));
        if frozen.any(|f| {
            captures.iter().any(|(c, ..)| {
                !(f.at..f.end).contains(&c.at)
                    && (c.at >= f.end || c.scope.function.is_some() || f.scope.function.is_some())
            })
        }) {
            return site(false);
        }
        // A capture reaches the read: earlier in the same function, or at
        // the top level before each point where the read may run. A
        // valueless `local` hides it until its function captures again, and
        // hides it from every other function, which its own may call.
        let function = e.scope.function.as_ref();
        let unsets: Vec<_> = on_name()
            .filter_map(|(e, _)| match &e.kind {
                Kind::Unset { reach, .. } => Some((e, reach)),
                _ => None,
            })
            .collect();
        if function.is_some()
            && unsets
                .iter()
                .any(|(u, _)| u.scope.function.as_ref() != function)
        {
            return site(false);
        }
        let visible: Vec<_> = (captures.iter())
            .filter(|(_, _, _, reach, _)| reach.contains(&at))
            .collect();
        let hidden = (unsets.iter())
            .filter(|(u, reach)| reach.contains(&at) && u.at < at)
            .any(|(u, _)| !visible.iter().any(|(c, ..)| u.at < c.at && c.at < at));
        let reaches = |q: &Instance| {
            visible.iter().any(|(c, of, ..)| match &c.scope.function {
                None => of.iter().any(|i| flow.ahead(i, q)),
                Some(f) => Some(f) == function && c.at < at,
            })
        };
        // The point where a form is evaluated decides its directory.
        let moved = captures.iter().any(|(c, _, _, _, value)| {
            (flow.places(value.start, &c.scope).iter()).any(|v| self.moved(flow, v, value))
        }) || (relative && queries.iter().any(|q| self.moved(flow, q, &(at..at))));
        site(!hidden && queries.iter().all(reaches) && !moved)
    }

    fn effects(&self) -> Effects {
        let mut effects = Effects {
            defines: self.defines.clone(),
            ..Effects::default()
        };
        for e in &self.list {
            match &e.kind {
                Kind::Opaque => effects.opaque = true,
                Kind::Redefine => effects.redefines = true,
                Kind::Move => effects.moves |= e.scope.confine.is_none(),
                Kind::Capture { name, .. }
                | Kind::Write { name }
                | Kind::Unset { name, .. }
                | Kind::Read {
                    name,
                    freezes: true,
                    ..
                } => {
                    effects.names.insert(name.clone());
                }
                _ => {}
            }
        }
        effects
    }
}

// Where code may run in the script's flow.
#[derive(Debug, Clone, PartialEq)]
enum Place {
    // A position at the top level, then one in each function called on the
    // way, the last one where the code itself is.
    At(Vec<usize>),
    // Any point from this top-level position on: trap code, or a function
    // named somewhere other than as a command.
    Onward(usize),
    // Only after the script has run: a function it never calls, which a
    // script that sources it may call.
    Outside,
}

// One point where code may run.
#[derive(Debug, Clone)]
struct Instance {
    place: Place,
    // The child shell it stays in: the path to the code that holds that
    // child shell, and its range there.
    confine: Option<(Vec<usize>, Range<usize>)>,
}

impl Instance {
    // The same code, run at any point from here on.
    fn onward(self) -> Self {
        match &self.place {
            Place::At(path) => Instance {
                place: Place::Onward(path.first().copied().unwrap_or_default()),
                confine: self.confine,
            },
            _ => self,
        }
    }

    // Whether its child shell, if it is in one, holds `q`.
    fn holds(&self, q: &Instance) -> bool {
        let Some((prefix, range)) = &self.confine else {
            return true;
        };
        match &q.place {
            Place::At(path) => {
                path.starts_with(prefix)
                    && path.get(prefix.len()).is_some_and(|at| range.contains(at))
            }
            _ => false,
        }
    }

    // Whether it may run at all while `q` may: code that runs only after
    // the script affects only code that does too.
    fn runs_with(&self, q: &Instance) -> bool {
        self.place != Place::Outside || q.place == Place::Outside
    }
}

// Where the events of a script may run. The events of a function body run
// at each call of the function, and at any point from each other use of its
// name on.
struct Flow<'a> {
    events: &'a Events,
    // Each point where a function may be called, by the start of its body.
    entries: HashMap<usize, Vec<Instance>>,
    // Each point where each event may run, by its index in the list.
    of: Vec<Vec<Instance>>,
}

impl<'a> Flow<'a> {
    // At most this many points per function; beyond them, any point from
    // the first on.
    const POINTS: usize = 64;

    fn new(events: &'a Events) -> Self {
        let mut flow = Flow {
            events,
            entries: HashMap::new(),
            of: vec![],
        };
        for (f, _) in &events.functions {
            flow.entry(f, &mut HashSet::new());
        }
        let of = (events.list.iter())
            .map(|e| flow.places(e.end, &e.scope))
            .collect();
        flow.of = of;
        flow
    }

    // Each point where the function with body `f` may be called: each
    // call, through the functions that call it in turn, and any point from
    // each other use of its name on, or of a `source` that may call it. A
    // function the script never calls runs only after it.
    fn entry(&mut self, f: &Range<usize>, active: &mut HashSet<usize>) -> Vec<Instance> {
        if let Some(found) = self.entries.get(&f.start) {
            return found.clone();
        }
        // A function that calls itself, directly or not, may run at any
        // point.
        if !active.insert(f.start) {
            let anywhere = Instance {
                place: Place::Onward(0),
                confine: None,
            };
            return vec![anywhere];
        }
        let events = self.events;
        let name = (events.functions.iter())
            .find(|(g, _)| g == f)
            .map(|(_, name)| name.as_str())
            .filter(|name| !name.is_empty());
        let calls = (events.calls.iter()).map(|c| (c, false));
        let mut found = vec![];
        // A file it sources may call any of its functions defined by then,
        // from there on; a `source` in the function itself runs only once
        // it is called.
        let defined = |e: &Event| {
            f.start < e.at
                || e.scope.function.is_some()
                || (events.loops.iter()).any(|l| l.contains(&e.at) && l.contains(&f.start))
        };
        let sources: Vec<_> = (events.list.iter())
            .filter(|e| matches!(e.kind, Kind::Source) && name.is_some())
            .filter(|e| !f.contains(&e.at) && defined(e))
            .collect();
        // The sourced file runs once the command's own words are expanded.
        for e in sources {
            for i in self.at(e.end, &e.scope, active) {
                found.push(i.onward());
            }
        }
        // So may a command this file does not define, after a `source`: it
        // may be a function of the sourced file that calls one of these.
        let sourced = (events.list.iter())
            .filter(|e| matches!(e.kind, Kind::Source))
            .map(|e| e.at)
            .min();
        let foreign: Vec<_> = (events.calls.iter())
            .filter(|(word, at, scope)| {
                name.is_some()
                    && !events.defines.contains(word)
                    && !f.contains(at)
                    && sourced.is_some_and(|s| s < *at || scope.function.is_some())
                    && (f.start < *at || scope.function.is_some())
            })
            .collect();
        for (_, at, scope) in foreign {
            for i in self.at(*at, scope, active) {
                found.push(i.onward());
            }
        }
        for ((word, at, scope), onward) in calls.chain(events.uses.iter().map(|u| (u, true))) {
            if Some(word.as_str()) != name {
                continue;
            }
            for i in self.at(*at, scope, active) {
                found.push(if onward { i.onward() } else { i });
            }
        }
        active.remove(&f.start);
        if found.len() > Self::POINTS {
            let first = (found.iter())
                .filter_map(|i| match &i.place {
                    Place::At(path) => path.first().copied(),
                    Place::Onward(at) => Some(*at),
                    Place::Outside => None,
                })
                .min();
            let place = first.map_or(Place::Outside, Place::Onward);
            found = vec![Instance {
                place,
                confine: None,
            }];
        }
        if found.is_empty() {
            let outside = Instance {
                place: Place::Outside,
                confine: None,
            };
            found.push(outside);
        }
        self.entries.insert(f.start, found.clone());
        found
    }

    // Each point where code at `at` in `scope` may run, while the points of
    // the functions are still being worked out.
    fn at(&mut self, at: usize, scope: &Scope, active: &mut HashSet<usize>) -> Vec<Instance> {
        let entries = (scope.function.as_ref()).map(|f| self.entry(f, active));
        place(entries.as_deref(), at, scope)
    }

    // Each point where code at `at` in `scope` may run.
    fn places(&self, at: usize, scope: &Scope) -> Vec<Instance> {
        let entries = (scope.function.as_ref()).and_then(|f| self.entries.get(&f.start));
        place(entries.map(Vec::as_slice), at, scope)
    }

    // Whether code at `a` may run before code that starts at `q`: earlier
    // in the flow or, with `loops`, later in a loop around both.
    fn before(&self, a: &Instance, q: &Instance, loops: bool) -> bool {
        match (&a.place, &q.place) {
            (Place::Outside, Place::Outside) => true,
            (Place::Outside, _) => false,
            (_, Place::Outside | Place::Onward(_)) => true,
            (Place::Onward(from), Place::At(path)) => path.first().is_some_and(|at| {
                at > from
                    || (loops
                        && (self.events.loops.iter()).any(|l| l.contains(from) && l.contains(at)))
            }),
            (Place::At(a), Place::At(q)) => a <= q || (loops && self.looped(a, q)),
        }
    }

    // Whether top-level code at `a` has run before code that starts at `q`,
    // wherever `q` runs: code that runs from a point on runs only after what
    // comes before that point, and code that runs after the script after
    // all of it.
    fn ahead(&self, a: &Instance, q: &Instance) -> bool {
        match (&a.place, &q.place) {
            (_, Place::Outside) => true,
            (Place::At(a), Place::Onward(from)) => a.first().is_some_and(|a| a <= from),
            (Place::At(a), Place::At(q)) => a <= q,
            _ => false,
        }
    }

    // Whether a loop holds both points, at a call they share or where their
    // paths part.
    fn looped(&self, a: &[usize], q: &[usize]) -> bool {
        for (x, y) in a.iter().zip(q) {
            let both = |l: &Range<usize>| l.start <= *x && *x <= l.end && l.contains(y);
            if self.events.loops.iter().any(both) {
                return true;
            }
            if x != y {
                break;
            }
        }
        false
    }
}

// Each point where code at `at` in `scope` may run, given the points where
// its function may be called.
fn place(entries: Option<&[Instance]>, at: usize, scope: &Scope) -> Vec<Instance> {
    let found = match (&scope.function, entries) {
        (Some(f), Some(entries)) => (entries.iter())
            .map(|e| match &e.place {
                Place::At(path) => {
                    // A child shell in the function, else the one around
                    // the call.
                    let inner = scope.confine.clone().filter(|c| f.contains(&c.start));
                    let mut here = path.clone();
                    here.push(at);
                    Instance {
                        place: Place::At(here),
                        confine: inner
                            .map(|c| (path.clone(), c))
                            .or_else(|| e.confine.clone()),
                    }
                }
                _ => e.clone(),
            })
            .collect(),
        _ => vec![Instance {
            place: Place::At(vec![at]),
            confine: scope.confine.clone().map(|c| (vec![], c)),
        }],
    };
    match scope.onward {
        true => found.into_iter().map(Instance::onward).collect(),
        false => found,
    }
}

// A name the shell itself assigns, which never holds a directory the script
// put there.
fn shell_written(name: &str) -> bool {
    name.starts_with("BASH_")
        || matches!(
            name,
            "REPLY"
                | "MAPFILE"
                | "OPTARG"
                | "OPTIND"
                | "OPTERR"
                | "PWD"
                | "OLDPWD"
                | "RANDOM"
                | "SRANDOM"
                | "LINENO"
                | "SECONDS"
                | "PIPESTATUS"
                | "COPROC"
                | "FUNCNAME"
                | "_"
                | "IFS"
                | "PATH"
                | "HOME"
                | "CDPATH"
        )
}

// The names arithmetic or code text may assign: each word in it that can
// be a variable name. The grammar leaves this text as one word.
fn operands(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !name_char(c))
        .filter(|t| t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
}

// The text of a value outside expansions, after quote removal, and the
// variables it expands.
fn value_parts(value: Node, src: &str) -> (Vec<String>, Vec<String>) {
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let mut parts = vec![];
    flatten(value, &mut parts);
    let mut fixed = vec![];
    let mut reads = vec![];
    for part in parts {
        match part.ty() {
            b"simple_expansion" | b"expansion" => {
                let name = part
                    .children()
                    .into_iter()
                    .find(|c| c.ty() == b"variable_name");
                reads.extend(name.map(|n| text(n).to_owned()));
            }
            _ => fixed.extend(unquoted(part, src)),
        }
    }
    (fixed, reads)
}

// Whether a computed command name runs a file: a literal `/` in it means
// the shell never looks it up as a builtin or a function.
fn runs_file(cmd: Node, src: &str) -> bool {
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let mut parts = vec![];
    flatten(unwrap(cmd, b"command_name"), &mut parts);
    parts.iter().any(|p| {
        matches!(p.ty(), b"word" | b"string_content" | b"raw_string") && text(*p).contains('/')
    })
}

// A command's name and arguments with any `builtin`, `command` or `time`
// before it removed: `command eval x` runs `eval` with `x`. No name when it
// is computed. None for `command -v` and `-V`, which only look a name up.
fn command_words(command: Node, src: &str) -> Option<(Option<String>, Vec<Node>)> {
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let mut args = arguments(command);
    let mut name = command
        .field(b"name")
        .and_then(|c| unquoted(unwrap(c, b"command_name"), src));
    while matches!(name.as_deref(), Some("builtin" | "command" | "time")) {
        let lookup = name.as_deref() == Some("command");
        while args.first().is_some_and(|a| text(*a).starts_with('-')) {
            let option = unquoted(args.remove(0), src).unwrap_or_default();
            if option == "--" {
                break;
            }
            if lookup && !option.starts_with("--") && option.contains(['v', 'V']) {
                return None;
            }
        }
        name = (!args.is_empty())
            .then(|| unquoted(args.remove(0), src))
            .flatten();
    }
    Some((name, args))
}

// The command that `exec`, `env`, `nohup`, `sudo` or `xargs` runs: its first
// operand after their options and, for `env`, its assignments.
fn wrapped<'a>(wrapper: &str, args: &'a [Node], src: &str) -> Option<&'a Node> {
    // The options whose value is the next word.
    let valued: &[&str] = match wrapper {
        "exec" => &["-a"],
        "env" => &["-u", "-C", "-S"],
        "sudo" => &["-u", "-g", "-C", "-D", "-h", "-p", "-r", "-t", "-T", "-U"],
        "xargs" => &["-a", "-d", "-E", "-I", "-L", "-n", "-P", "-s"],
        _ => &[],
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let Some(word) = unquoted(*arg, src) else {
            return Some(arg);
        };
        if word == "--" {
            return rest.next();
        }
        if word.len() > 1 && word.starts_with('-') {
            if valued.contains(&word.as_str()) {
                rest.next();
            }
            continue;
        }
        if wrapper == "env" && word.contains('=') {
            continue;
        }
        return Some(arg);
    }
    None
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
// `h` and `\U00000068` all stand for `h`.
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

// A path under the script's own directory: `"$here/b.sh"`,
// `"${SCRIPT_DIR}/b.sh"`, `$here/b.sh` or `"$(dirname "$0")/b.sh"`. Its head,
// and the path below the directory. Any other expansion in the word leaves
// the path unknown.
fn own_path(word: Node, src: &str) -> Option<(Head, String)> {
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    let mut parts = vec![];
    flatten(unwrap(word, b"command_name"), &mut parts);
    let (head, rest) = parts.split_first()?;
    let head = match head.ty() {
        b"command_substitution" => Head::Form(own_dir(*head, src)?, head.start()..head.end()),
        b"simple_expansion" | b"expansion" => {
            Head::Variable(bare(*head).filter(|v| v.ty() == b"variable_name")?)
        }
        _ => return None,
    };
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
    Some((head, literal(file)?.to_owned()))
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
// relative to the working directory, or a `$(cd ... && pwd)` wrapper of
// one, which is absolute, quoted or bare, with `BASH_SOURCE` in place of
// `$0` and the options that keep the directory the same.
fn own_dir(value: Node, src: &str) -> Option<Form> {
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
            .map(|zero| Form {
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
                .then_some(Form {
                    absolute: true,
                    zero: inner.zero,
                })
        }
        _ => None,
    }
}
