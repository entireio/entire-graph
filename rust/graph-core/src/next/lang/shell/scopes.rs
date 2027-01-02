//! Which paths of a shell script built from the directory the script lives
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
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

/// Where a shell path resolves from.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Base {
    /// A parsed source command whose argument is not a static path.
    Unknown,
    /// Beside the calling file, then under the repository root.
    #[default]
    Caller,
    /// Beside the calling file and nowhere else: `path` under the script's
    /// own directory, when `Shell::sites[site]` holds that directory.
    OwnDir { path: String, site: usize },
}

/// What the own-directory analysis of one shell file found.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Shell {
    /// Each path under the script's own directory, by `Base::OwnDir::site`.
    pub sites: Vec<Site>,
    /// Each `source` or `.`, in flow order.
    pub sources: Vec<Sourced>,
    /// What running this file does to a shell that sources it.
    pub effects: Effects,
}

/// One path under the script's own directory.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct Need {
    /// The variable the path reads.
    pub name: Option<String>,
    /// The working directory, which a relative directory depends on.
    pub place: bool,
}

/// One `source` or `.`: the file it runs, when that is a static path.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Sourced {
    pub target: Option<(String, Base)>,
    pub zero: bool,
}

/// What a file may do to the shell that sources it.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Effects {
    /// Code the engine does not follow: `eval`, a computed command name, a
    /// write to a computed name, an `alias` and the like.
    pub opaque: bool,
    /// A function named `dirname`, `pwd` or `cd`.
    pub redefines: bool,
    /// A `cd`, `pushd` or `popd`, in a child shell or not.
    pub moves: bool,
    /// A `source` or `.` of a file, by its name after `builtin`, `command`
    /// and `time`.
    pub sources_file: bool,
    /// Every variable it assigns, declares or unsets.
    pub names: HashSet<String>,
    /// Every function and alias it defines: a command of that name runs
    /// it instead.
    pub defines: HashSet<String>,
}

/// The analysis of one file: its `Shell`, and where its paths are.
pub(super) struct Analysis {
    pub shell: Shell,
    // A Zsh source in a child shell makes its functions visible only there.
    pub child_sources: HashMap<usize, usize>,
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

pub(super) fn analyze(root: Node, src: &str, lang: Language) -> Analysis {
    let events = Events::collect(root, src, lang);
    let sites = events.evaluate(&Facts::new(&events));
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
        child_sources: events.child_sources,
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

impl Form {
    // Zsh's default FUNCTION_ARGZERO makes $0 the function name inside
    // a function. BASH_SOURCE is an ordinary variable throughout Zsh.
    fn trusted_in_zsh(self, facts: &Facts, site: &Event) -> bool {
        self.zero
            && site.scope.function.is_none()
            && !facts.names.get("0").is_some_and(|writes| {
                writes.iter().any(|w| {
                    w.scope.function.is_none()
                        && w.scope
                            .child
                            .as_ref()
                            .is_none_or(|child| child.contains(&site.at))
                        && facts.before(place_of(w), place(site.at, &site.scope), true)
                })
            })
    }
}

// Where an event runs.
#[derive(Debug, Clone, Default)]
struct Scope {
    // The innermost function body.
    function: Option<Range<usize>>,
    // In a child shell: a subshell, a substitution, a pipeline stage or a
    // command that `&` sends to the background.
    child: Option<Range<usize>>,
    // In an own-directory form, whose `cd` moves only its child shell.
    form: bool,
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
    // starts a command path.
    Read {
        name: String,
        site: Option<usize>,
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
    // Code the engine does not follow: `eval`, a computed command name, a
    // write to a computed name, an `alias` and the like.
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
    zsh: bool,
    list: Vec<Event>,
    defines: HashSet<String>,
    loops: Vec<Range<usize>>,
    sources: Vec<Option<(String, Base)>>,
    child_sources: HashMap<usize, usize>,
    paths: HashMap<usize, (String, usize)>,
    sites: usize,
    // The sites whose path is not quoted, which splits on a space in the
    // directory or on any `IFS`.
    split: HashSet<usize>,
    // Computed code for `EXIT`, which may change the paths of a function.
    late: bool,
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

    fn collect(root: Node, src: &str, lang: Language) -> Self {
        let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
        let mut ev = Self {
            zsh: lang == Language::Zsh,
            ..Self::default()
        };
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
            // Each of these runs in a child shell.
            let inner = matches!(
                n.ty(),
                b"subshell" | b"command_substitution" | b"process_substitution"
            );
            let form =
                scope.form || (n.ty() == b"command_substitution" && own_dir(n, src).is_some());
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
                // Zsh runs the last foreground pipeline stage in the caller.
                let separate = background.contains(&child.start())
                    || (n.ty() == b"pipeline" && (!ev.zsh || child.end() != n.end()));
                let scope = Scope {
                    function: function.clone(),
                    child: if separate {
                        Some(child.start()..child.end())
                    } else if inner {
                        Some(span.clone())
                    } else {
                        scope.child.clone()
                    },
                    form,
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
                    ev.defines.extend(name);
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
                            false => Kind::Read { name, site: None },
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
                    // Only `-r` and `-x` keep a value as it is assigned: `-g`
                    // writes from a function, `-i`, `-l` and `-u` change what
                    // is stored, `-a` and `-A` make an array.
                    let mut keeps = true;
                    let mut readonly = keyword == b"readonly";
                    for c in n.children() {
                        if ev.zsh && assigns_zero(c, src) {
                            ev.push(c.start()..c.end(), &scope, Kind::Write { name: "0".into() });
                            continue;
                        }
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
                                // A nameref writes whatever variable it names,
                                // and an integer evaluates values as arithmetic.
                                if scoped && letters.contains(['n', 'i']) {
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
                        if valued {
                            declared.insert(c.start(), keeps.then_some(local));
                            continue;
                        }
                        claimed.insert(v.start());
                        let at = v.start()..v.end();
                        // `readonly here` makes any later assignment fail, so
                        // it counts as a write.
                        if !keeps || readonly {
                            ev.push(at, &scope, Kind::Write { name });
                        } else if local {
                            // `local here` starts an empty variable there.
                            if let Some(f) = &scope.function {
                                locals.insert((f.start, name.clone()));
                            }
                            let kind = Kind::Unset {
                                name,
                                local: true,
                                reach: scope.function.clone().unwrap_or(whole.clone()),
                            };
                            ev.push(at, &scope, kind);
                        } else {
                            // `export here` keeps the value: a read.
                            ev.push(at, &scope, Kind::Read { name, site: None });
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
                    // `CDPATH` changes where every `cd` goes and `BASH_ARGV0`
                    // what `$0` is; a prefix such as `CDPATH= cd` sets them for
                    // that command only.
                    if parent.ty() != b"command" && matches!(name.as_str(), "CDPATH" | "BASH_ARGV0")
                    {
                        ev.push(span.clone(), &scope, Kind::Opaque);
                    }
                    let value = n.field(b"value");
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
                    // that command only, and one in a child shell stays there.
                    let keeps = match parent.ty() {
                        b"declaration_command" => declared.get(&n.start()).copied().flatten(),
                        b"command" => None,
                        _ => Some(false),
                    };
                    let plain = n.all_children().iter().any(|c| c.ty() == b"=");
                    let form = value.and_then(|v| own_dir(v, src).map(|f| (f, v)));
                    let keeps = keeps.filter(|_| plain && scope.child.is_none());
                    let (Some(local), Some((form, value))) = (keeps, form) else {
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
                        scope.function.clone().filter(|_| local),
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
                        if ev.zsh && assigns_zero(unwrap(cmd, b"command_name"), src) {
                            ev.push(
                                cmd.start()..cmd.end(),
                                &scope,
                                Kind::Write { name: "0".into() },
                            );
                            continue;
                        }
                        ev.site(cmd, src, &scope, &mut claimed);
                        let runs = literal(text(cmd)).is_some_and(|c| {
                            matches!(c, "source" | ".") || interpreter(c).is_some()
                        });
                        if let Some(arg) = n.field(b"argument").filter(|_| runs) {
                            ev.site(arg, src, &scope, &mut claimed);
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
        ev
    }

    // An own-directory path in `word`: its site, and the event of its head.
    fn site(&mut self, word: Node, src: &str, scope: &Scope, claimed: &mut HashSet<usize>) {
        let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
        let Some((head, path)) = own_path(word, src, self.zsh) else {
            return;
        };
        let site = self.sites;
        self.sites += 1;
        self.paths.insert(word.start(), (path, site));
        let whole = unwrap(word, b"command_name");
        let first = match whole.ty() {
            b"concatenation" | b"command_name" => whole.children().first().copied(),
            _ => Some(whole),
        };
        if first.is_some_and(|f| !matches!(f.ty(), b"string" | b"raw_string")) {
            self.split.insert(site);
        }
        let span = word.start()..word.end();
        let kind = match head {
            Head::Variable(v) => {
                claimed.insert(v.start());
                Kind::Read {
                    name: text(v).to_owned(),
                    site: Some(site),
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
        (!root.has_error()).then(|| Self::collect(root, code, Language::Bash))
    }

    // The code of the trap the command at `span` sets: each of its events
    // may run at any point from there on.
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
                Kind::Read { name, .. } => Kind::Read { name, site: None },
                Kind::Direct { .. } => continue,
                Kind::Source => {
                    self.sources.push(None);
                    Kind::Source
                }
                kind => kind,
            };
            self.push(span.clone(), &scope, kind);
        }
        self.defines.extend(code.defines);
    }

    // The events of a command, by its name after `builtin`, `command` and
    // `time`.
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
        // The word an argument gives a builtin that stores into the name it
        // starts with.
        let mut writes = Vec::<String>::new();
        let mut opaque = false;
        // Even a redirected source only loads functions into its own shell.
        if let Some(child) = scope
            .child
            .as_ref()
            .filter(|_| self.zsh && matches!(name, "source" | "."))
        {
            self.child_sources.insert(span.start, child.end);
        }
        match name {
            "eval" => opaque = true,
            "source" | "." if fed => opaque = true,
            "source" | "." => {
                let target = args.first().and_then(|a| {
                    if self.zsh && process_substitution(*a, src) {
                        return None;
                    }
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
            "cd" | "pushd" | "popd" if !scope.form => self.push(span.clone(), scope, Kind::Move),
            // Its operands, and the value of `-a`; the values of its other
            // options are text.
            "read" => {
                let mut rest = args.iter();
                while let Some(arg) = rest.next() {
                    let Some(word) =
                        unquoted(*arg, src).filter(|w| w.len() > 1 && w.starts_with('-'))
                    else {
                        match unquoted(*arg, src) {
                            Some(word) => writes.push(word),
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
                            writes.push(attached.to_owned());
                        } else if attached.is_empty() {
                            let value = rest.next();
                            if letter == 'a' {
                                match value.and_then(|v| unquoted(*v, src)) {
                                    Some(word) => writes.push(word),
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
                        // A computed word with more after it may be the
                        // option: `printf "$opt" here x` with `opt=-v`.
                        opaque |= lead.is_empty() && rest.len() > 0;
                        break;
                    };
                    // `printf "-$o" here x` computes its option letters, and
                    // `-v"$name"` the name it stores into.
                    let Some(word) = unquoted(*arg, src) else {
                        opaque = true;
                        break;
                    };
                    let letters: String = flags
                        .chars()
                        .take_while(char::is_ascii_alphabetic)
                        .collect();
                    let Some(at) = letters.find(letter) else {
                        continue;
                    };
                    let attached = &word[1 + at + letter.len_utf8()..];
                    if attached.is_empty() {
                        match rest.next().map(|v| unquoted(*v, src)) {
                            Some(Some(word)) => writes.push(word),
                            Some(None) => opaque = true,
                            None => {}
                        }
                    } else {
                        writes.push(attached.to_owned());
                    }
                    break;
                }
            }
            "getopts" => match args.get(1).map(|a| unquoted(*a, src)) {
                Some(Some(word)) => writes.push(word),
                Some(None) => opaque = true,
                None => {}
            },
            // The array an operand names; the values of its options are text.
            "mapfile" | "readarray" => {
                let mut rest = args.iter();
                while let Some(arg) = rest.next() {
                    match unquoted(*arg, src) {
                        Some(word) if word.len() > 1 && word.starts_with('-') => {
                            // `-C` runs its text as code.
                            opaque |= word.contains('C');
                            let letter = word.chars().last().unwrap_or('-');
                            if "dnOsuCc".contains(letter) {
                                rest.next();
                            }
                        }
                        Some(word) => writes.push(word),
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
                    writes.push(word);
                }
            }
            // `trap CODE SIGNAL...` runs its code whenever a signal arrives,
            // `DEBUG` before every command: at any point from here on. Code
            // that is text is parsed and runs there, and code that is
            // computed is unknown, like `eval`. Computed code for `EXIT`
            // alone runs after every top-level path, too late to change one,
            // but it may call a function whose paths it changes.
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
                if !signals.is_empty() && !reset {
                    match code.as_deref().and_then(Events::parse) {
                        Some(code) => self.adopt(code, span.clone(), scope),
                        None if at_exit => self.late = true,
                        None => opaque = true,
                    }
                }
            }
            // `alias` text runs as code wherever the name is used, and a
            // name it defines replaces that command: unknown code.
            "alias" => {
                for arg in args {
                    let word = unquoted(*arg, src);
                    let defined = word.as_deref().and_then(|w| w.split_once('='));
                    self.defines
                        .extend(defined.map(|(alias, _)| alias.to_owned()));
                    opaque |= word.is_none() || defined.is_some();
                }
            }
            // Text these run as code later.
            "bind" | "complete" | "compgen" => opaque = true,
            "coproc" if args.len() > 1 => {
                if let Some(word) = unquoted(args[0], src) {
                    writes.push(word);
                }
            }
            _ => {}
        }
        for word in writes {
            let end = word.find(|c: char| !name_char(c)).unwrap_or(word.len());
            // `printf -v 'arr[here=0]'` evaluates its subscript as arithmetic.
            opaque |= word[end..].starts_with('[');
            if word[..end].starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                let name = word[..end].to_owned();
                // `read CDPATH` or `printf -v BASH_ARGV0` as an assignment.
                opaque |= matches!(name.as_str(), "CDPATH" | "BASH_ARGV0");
                self.push(span.clone(), scope, Kind::Write { name });
            }
        }
        if opaque {
            self.push(span.clone(), scope, Kind::Opaque);
        }
    }

    // Each site, decided from the events alone.
    fn evaluate(&self, facts: &Facts) -> Vec<Site> {
        let mut sites = vec![Site::default(); self.sites];
        for e in &self.list {
            match &e.kind {
                Kind::Read {
                    name,
                    site: Some(site),
                } => sites[*site] = facts.read(name, e, self.zsh),
                Kind::Direct { form, site, value } => {
                    let q = place(value.start, &e.scope);
                    let need = Need {
                        name: None,
                        place: true,
                    };
                    sites[*site] = Site {
                        trusted: !facts.blocked
                            && !facts.moved(q)
                            && (!self.zsh || form.trusted_in_zsh(facts, e)),
                        guard: (facts.sources_before(q, value.start).into_iter())
                            .map(|i| (i, need.clone()))
                            .collect(),
                        zero: form.zero,
                    };
                }
                _ => {}
            }
        }
        for site in &self.split {
            sites[*site].trusted = false;
        }
        if self.late {
            for e in self.list.iter().filter(|e| e.scope.function.is_some()) {
                if let Kind::Read {
                    site: Some(site), ..
                }
                | Kind::Direct { site, .. } = &e.kind
                {
                    sites[*site].trusted = false;
                }
            }
        }
        sites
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
                Kind::Move => effects.moves = true,
                Kind::Source => effects.sources_file = true,
                Kind::Capture { name, .. } | Kind::Write { name } | Kind::Unset { name, .. } => {
                    effects.names.insert(name.clone());
                }
                _ => {}
            }
        }
        effects
    }
}

// Where code may run in the script's flow.
#[derive(Debug, Clone, Copy)]
enum Place {
    // At this top-level position.
    At(usize),
    // At any point from this top-level position on.
    Onward(usize),
}

// Where code at `at` in `scope` may run: a function body at any point from
// its definition on, and trap code from its `trap` on.
fn place(at: usize, scope: &Scope) -> Place {
    match (&scope.function, scope.onward) {
        (Some(f), _) => Place::Onward(f.start),
        (None, true) => Place::Onward(at),
        (None, false) => Place::At(at),
    }
}

// Where the event `e` may run.
fn place_of(e: &Event) -> Place {
    place(e.end, &e.scope)
}

// What every site of a file looks up, worked out once, so that deciding all
// of them takes time in proportion to the file.
struct Facts<'a> {
    #[cfg(test)]
    steps: std::cell::Cell<usize>,
    loops: &'a [Range<usize>],
    // Code the engine does not follow, or a redefined `dirname`, `pwd` or
    // `cd`, anywhere: then no form computes what it seems to.
    blocked: bool,
    // The first top-level position at which a `cd`, `pushd` or `popd`, in
    // a child shell or not, may already have run, and each loop around one.
    moves: Option<usize>,
    looped_moves: Vec<Range<usize>>,
    // Where each `source` may run, and its span.
    sources: Vec<(Place, Range<usize>)>,
    // The captures, writes and unsets of each name.
    names: HashMap<&'a str, Vec<&'a Event>>,
}

impl<'a> Facts<'a> {
    fn new(events: &'a Events) -> Self {
        let mut facts = Facts {
            #[cfg(test)]
            steps: Default::default(),
            loops: &events.loops,
            blocked: false,
            moves: None,
            looped_moves: vec![],
            sources: vec![],
            names: HashMap::new(),
        };
        let mut moves = vec![];
        for e in &events.list {
            match &e.kind {
                Kind::Opaque | Kind::Redefine => facts.blocked = true,
                Kind::Move => moves.push(place_of(e)),
                Kind::Source => facts.sources.push((place_of(e), e.at..e.end)),
                Kind::Capture { name, .. } | Kind::Write { name } | Kind::Unset { name, .. } => {
                    facts.names.entry(name).or_default().push(e);
                }
                _ => {}
            }
        }
        // Code at a position runs from there on; code that may run from a
        // position on runs only after it.
        facts.moves = (moves.iter())
            .map(|m| match m {
                Place::At(a) => *a,
                Place::Onward(a) => a + 1,
            })
            .min();
        let mut starts: Vec<_> = (moves.iter())
            .map(|(Place::At(a) | Place::Onward(a))| *a)
            .collect();
        starts.sort_unstable();
        facts.looped_moves = (events.loops.iter())
            .filter(|l| {
                let i = starts.partition_point(|a| *a < l.start);
                starts.get(i).is_some_and(|a| *a <= l.end)
            })
            .cloned()
            .collect();
        facts
    }

    // Whether code at `a` may run before code that starts at `q`: earlier
    // in the flow or, with `loops`, later in a loop around both.
    fn before(&self, a: Place, q: Place, loops: bool) -> bool {
        let looped = |a: usize, q: usize| {
            #[cfg(test)]
            self.steps.set(self.steps.get() + self.loops.len());
            loops && (self.loops.iter()).any(|l| l.start <= a && a <= l.end && l.contains(&q))
        };
        match (a, q) {
            (_, Place::Onward(_)) => true,
            (Place::At(a), Place::At(q)) => a <= q || looped(a, q),
            (Place::Onward(a), Place::At(q)) => a < q || looped(a, q),
        }
    }

    // Whether the shell may have changed directory before `q`: after a
    // `cd`, `pushd` or `popd`, in a child shell or not, or later in a loop
    // around `q`.
    fn moved(&self, q: Place) -> bool {
        #[cfg(test)]
        self.steps.set(self.steps.get() + self.looped_moves.len());
        match q {
            Place::Onward(_) => self.moves.is_some(),
            Place::At(q) => {
                self.moves.is_some_and(|m| m <= q)
                    || self.looped_moves.iter().any(|l| l.contains(&q))
            }
        }
    }

    // The `source` commands that may run before `q`, which starts at `at`:
    // every one before it, and every one later in a loop around it.
    fn sources_before(&self, q: Place, at: usize) -> Vec<usize> {
        #[cfg(test)]
        self.steps.set(self.steps.get() + self.sources.len());
        (self.sources.iter().enumerate())
            .filter(|(_, (s, span))| !span.contains(&at) && self.before(*s, q, true))
            .map(|(i, _)| i)
            .collect()
    }

    // A read of `name` by the site event `e`, which starts a command path.
    // It holds the directory when every event on the name is an
    // own-directory capture or a read, a capture reaches the read, and no
    // capture is evaluated after the shell may have moved, nor read after
    // it when it is relative.
    fn read(&self, name: &str, e: &Event, zsh: bool) -> Site {
        let at = e.at;
        let q = place(at, &e.scope);
        let on_name = || {
            let events = self.names.get(name).map_or(&[][..], Vec::as_slice);
            #[cfg(test)]
            self.steps.set(self.steps.get() + events.len());
            events.iter().copied()
        };
        let captures: Vec<_> = on_name()
            .filter_map(|e| match &e.kind {
                Kind::Capture {
                    form, reach, value, ..
                } => Some((e, *form, reach, place(value.start, &e.scope), value)),
                _ => None,
            })
            .collect();
        let relative = captures.iter().any(|(_, form, ..)| !form.absolute);
        let mut guard = BTreeMap::<usize, Need>::new();
        for i in self.sources_before(q, at) {
            let need = Need {
                name: Some(name.to_owned()),
                place: relative,
            };
            guard.insert(i, need);
        }
        for (.., v, value) in &captures {
            for i in self.sources_before(*v, value.start) {
                (guard.entry(i))
                    .or_insert(Need {
                        name: None,
                        place: true,
                    })
                    .place = true;
            }
        }
        let site = |trusted| Site {
            trusted,
            guard: guard.clone().into_iter().collect(),
            zero: captures.iter().any(|(_, form, ..)| form.zero),
        };
        // The shell assigns some names itself.
        if shell_written(name) || self.blocked {
            return site(false);
        }
        // Allowed: captures, reads, and a valueless `local` in a function.
        if on_name().any(|w| {
            matches!(
                w.kind,
                Kind::Write { .. } | Kind::Unset { local: false, .. }
            )
        }) {
            return site(false);
        }
        // A capture reaches the read: earlier in the same function, or at
        // the top level before the read may run. A valueless `local` hides
        // it until its function captures again, and hides it from every
        // other function, which its own may call.
        let function = e.scope.function.as_ref();
        let unsets: Vec<_> = on_name()
            .filter_map(|e| match &e.kind {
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
            .filter(|(_, _, reach, ..)| reach.contains(&at))
            .collect();
        let hidden = (unsets.iter())
            .filter(|(u, reach)| reach.contains(&at) && u.at < at)
            .any(|(u, _)| !visible.iter().any(|(c, ..)| u.at < c.at && c.at < at));
        // Events are sorted by position. Start at the last visible capture.
        let reaching = visible.iter().rfind(|(c, ..)| match &c.scope.function {
            None => match (place_of(c), q) {
                (Place::At(c), Place::At(q) | Place::Onward(q)) => c <= q,
                _ => false,
            },
            Some(f) => Some(f) == function && c.at < at,
        });
        let Some((last, form, ..)) = reaching else {
            return site(false);
        };
        // Check $0 where the assignment evaluated it. A function can read
        // a top-level capture unless a conditional or deferred capture may
        // replace it with an untrusted value.
        if zsh
            && (!form.trusted_in_zsh(self, last)
                || captures.iter().any(|(c, form, ..)| {
                    !form.trusted_in_zsh(self, c)
                        && self.before(place_of(c), q, true)
                        && (c.end > last.at
                            || c.scope.onward
                            || c.scope.function != last.scope.function)
                }))
        {
            return site(false);
        }
        // The point where a form is evaluated decides its directory.
        let moved = captures.iter().any(|(.., v, _)| self.moved(*v)) || (relative && self.moved(q));
        site(!hidden && !moved)
    }
}

// The Zsh grammar parses a numeric assignment as a command word. Only a
// leading, unquoted word can supply the assignment operator, even when
// the value continues in a quoted string or expansion.
fn assigns_zero(node: Node, src: &str) -> bool {
    let first = if node.ty() == b"concatenation" {
        let Some(first) = node.children().into_iter().next() else {
            return false;
        };
        first
    } else {
        node
    };
    first.ty() == b"word"
        && src
            .get(first.start()..first.end())
            .is_some_and(|word| word.starts_with("0=") || word.starts_with("0+="))
}

// The Zsh grammar may split a process substitution from the adjacent
// literal prefix, and parses =(...) as an unquoted word.
pub(super) fn process_substitution(node: Node, src: &str) -> bool {
    let dynamic = |n: Node| {
        n.ty() == b"process_substitution"
            || (n.ty() == b"word"
                && src
                    .get(n.start()..n.end())
                    .is_some_and(|word| word.starts_with("=(")))
    };
    dynamic(node)
        || (node.ty() == b"concatenation" && node.children().into_iter().any(dynamic))
        || node
            .sibling(true)
            .is_some_and(|next| next.start() == node.end() && next.ty() == b"process_substitution")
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
    // An unquoted expansion first may split before the `/`: `$x/y` runs
    // whatever command the first field of `$x` names.
    let name = unwrap(cmd, b"command_name");
    let first = match name.ty() {
        b"concatenation" | b"command_name" => name.children().first().copied(),
        _ => Some(name),
    };
    let split = |f: &Node| {
        matches!(
            f.ty(),
            b"simple_expansion" | b"expansion" | b"command_substitution"
        )
    };
    if first.as_ref().is_some_and(split) {
        return false;
    }
    let mut parts = vec![];
    flatten(name, &mut parts);
    parts.iter().any(|p| {
        matches!(p.ty(), b"word" | b"string_content" | b"raw_string") && text(*p).contains('/')
    })
}

// A command's name and arguments with any `builtin`, `command` or `time`
// before it removed: `command eval x` runs `eval` with `x`. No name when it
// is computed. None for `command -v` and `-V`, which only look a name up.
fn command_words(command: Node, src: &str) -> Option<(Option<String>, Vec<Node>)> {
    let mut args = arguments(command);
    let mut name = command
        .field(b"name")
        .and_then(|c| unquoted(unwrap(c, b"command_name"), src));
    while matches!(name.as_deref(), Some("builtin" | "command" | "time")) {
        let lookup = name.as_deref() == Some("command");
        // Options after quote removal: `command "-p" eval` runs `eval`; a
        // computed word is the name.
        while (args.first()).is_some_and(|a| unquoted(*a, src).is_some_and(|w| w.starts_with('-')))
        {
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

// The narrower of two nested ranges.
fn narrower(a: Option<Range<usize>>, b: Option<Range<usize>>) -> Option<Range<usize>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if a.len() <= b.len() { a } else { b }),
        (a, b) => a.or(b),
    }
}

// What a word with no expansion in it stands for once its quotes and
// backslashes are removed: `h\ere`, `"her""e"` and `'here'` all stand for
// `here`. None when the word expands anything, or is a `$'...'` string,
// whose escapes are not decoded.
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
    if node.ty() != wrapper {
        return node;
    }
    let children = node.children();
    let [only] = children.as_slice() else {
        return node;
    };
    // Zsh hides literal text around an expansion. Only unwrap when the
    // expansion fills the entire quoted string.
    if wrapper == b"string" && (node.start() + 1 != only.start() || only.end() + 1 != node.end()) {
        return node;
    }
    *only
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
fn own_path(word: Node, src: &str, zsh: bool) -> Option<(Head, String)> {
    let word = unwrap(word, b"command_name");
    let mut parts = vec![];
    // Bash exposes string_content nodes. In Zsh opening the strings here
    // would discard literal text, so retain their parsed boundaries.
    match (zsh, word.ty()) {
        (true, b"concatenation") => parts = word.children(),
        (true, _) => parts.push(word),
        (false, _) => flatten(word, &mut parts),
    }
    let (first, rest) = parts.split_first()?;
    let mut tail = String::new();
    let head = if first.ty() == b"string" {
        let contents = first.children();
        let [head] = contents.as_slice() else {
            return None;
        };
        if head.start() != first.start() + 1 {
            return None;
        }
        tail.push_str(src.get(head.end()..first.end())?.strip_suffix('"')?);
        *head
    } else {
        *first
    };
    let head = match head.ty() {
        b"command_substitution" => Head::Form(own_dir(head, src)?, head.start()..head.end()),
        b"simple_expansion" | b"expansion" => {
            Head::Variable(bare(head).filter(|v| v.ty() == b"variable_name")?)
        }
        _ => return None,
    };
    for part in rest {
        let text = src.get(part.start()..part.end())?;
        let piece = match part.ty() {
            b"word" | b"string_content" => text,
            b"raw_string" => text.strip_prefix('\'')?.strip_suffix('\'')?,
            b"string" if part.children().is_empty() => text.strip_prefix('"')?.strip_suffix('"')?,
            _ => return None,
        };
        tail.push_str(piece);
    }
    let file = tail.strip_prefix('/')?.trim_start_matches('/');
    Some((head, literal(file)?.to_owned()))
}

// `"$0"`, `"${BASH_SOURCE}"` or `"${BASH_SOURCE[0]}"`: the path of the
// script itself, quoted, since a bare one splits on a space in it. Whether
// it is `$0`.
fn this_script(word: Node, src: &str) -> Option<bool> {
    let text = |node: Node| src.get(node.start()..node.end()).unwrap_or_default();
    if word.ty() != b"string" {
        return None;
    }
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
        // A prefix such as `CDPATH=x cd` may change where it goes; only an
        // empty `CDPATH=` keeps it.
        let prefixes = command
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"variable_assignment");
        if prefixes.into_iter().any(|p| text(p) != "CDPATH=") {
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
            // A bare `cd $(dirname "$0")` splits on a space in it.
            let inner = operand(cd, "cd", &["-P", "-L", "--"])
                .flatten()
                .filter(|dir| dir.ty() == b"string")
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

/// Quote removal on a command word can join adjacent literal fragments.
/// Keep only identifier-like words. Expansions, path resolution, shell
/// options and escapes inside double quotes need different semantics.
pub(super) fn compound_command(text: &str) -> Option<String> {
    // Bash and Zsh are opted in together through the shell family.

    if !text.contains(['\\', '\'', '"']) {
        return None;
    }
    let mut word = String::with_capacity(text.len());
    let mut quote = None;
    let mut chars = text.chars();
    while let Some(mut ch) = chars.next() {
        if quote == Some(ch) {
            quote = None;
            continue;
        }
        if quote.is_none() {
            match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    continue;
                }
                '\\' => ch = chars.next()?,
                _ => {}
            }
        }
        if !(ch.is_ascii_alphabetic()
            || ch == '_'
            || !word.is_empty() && (ch.is_ascii_digit() || ch == '-'))
        {
            return None;
        }
        word.push(ch);
    }
    (quote.is_none() && !word.is_empty() && word != "source" && interpreter(&word).is_none())
        .then_some(word)
}

#[test]
fn shell_command_word_joins_only_proven_fragments() {
    for source in [r"\compute", r"co\mpute", r#"'com'"pute""#, r#"com"pute""#] {
        assert_eq!(compound_command(source).as_deref(), Some("compute"));
    }
    for source in [
        r#""co\mpute""#,
        r"'com'$name",
        r"'com'$(pute)",
        r"'com'/*",
        r"'com'pu*te",
        r"'com'pute\",
        r#"com"pute"#,
        r"'sou'rce",
    ] {
        assert_eq!(compound_command(source), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The work of deciding every site of a script with `functions`
    // functions, each of which calls twenty others, moves and runs a
    // sibling: the shape on which placing each body at its calls once grew
    // faster than the file.
    fn steps(functions: usize) -> usize {
        let mut script = String::from("here=$(dirname \"$0\")\n");
        for i in 0..functions {
            let calls: Vec<_> = (1..=20)
                .map(|k| format!("f{}", (i * 7 + k * 13) % functions))
                .collect();
            let calls = calls.join("; ");
            script.push_str(&format!("f{i}() {{ {calls}; cd x; \"$here/b.sh\"; }}\n"));
        }
        for i in (0..functions).step_by(10) {
            script.push_str(&format!("f{i}\n\"$here/b.sh\"\n"));
        }
        let events = Events::parse(&script).expect("the script parses");
        let facts = Facts::new(&events);
        let sites = events.evaluate(&facts);
        assert_eq!(sites.len(), functions + functions / 10);
        facts.steps.get()
    }

    #[test]
    fn deciding_the_sites_grows_with_the_script() {
        let (one, two) = (steps(500), steps(1000));
        assert!(two <= 2 * one + one / 10, "{one} steps, then {two}");
    }
}
