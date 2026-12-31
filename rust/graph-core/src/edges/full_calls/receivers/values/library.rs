//! What the languages' own collections and functions return, as far as it
//! tells the type of a value taken from them. Anything not listed is
//! unknown.
use super::*;

/// A TypeScript library type.
pub(super) fn js_type(name: &str, args: Vec<Ty>) -> Ty {
    let mut args = args.into_iter();
    let mut arg = || args.next().unwrap_or(Ty::Unknown);
    match name {
        "Array" | "ReadonlyArray" | "Iterable" | "Iterator" | "IterableIterator" | "Generator"
        | "ArrayLike" => Ty::list(arg()),
        "Set" | "ReadonlySet" => Ty::set(arg()),
        "Map" | "ReadonlyMap" | "WeakMap" => {
            let key = arg();
            Ty::map(key, arg())
        }
        "Record" => {
            arg();
            Ty::record(arg())
        }
        "Promise" | "PromiseLike" => Ty::promise(arg()),
        "Awaited" => match arg() {
            Ty::Promise(value) => (*value).clone(),
            value => value,
        },
        "Readonly" | "Partial" | "Required" | "NonNullable" => arg(),
        "InstanceType" => match arg() {
            Ty::Class(class) => Ty::Object(class),
            _ => Ty::Unknown,
        },
        "String" => Ty::Text,
        _ => Ty::Unknown,
    }
}

/// A Python library type, as an annotation names it.
pub(super) fn python_type(name: &str, args: Vec<Ty>) -> Ty {
    let mut args = args.into_iter();
    let mut arg = || args.next().unwrap_or(Ty::Unknown);
    match name {
        "list" | "List" | "Sequence" | "MutableSequence" | "Iterable" | "Iterator"
        | "Collection" | "set" | "Set" | "frozenset" | "FrozenSet" | "AbstractSet"
        | "MutableSet" | "deque" | "Deque" | "Generator" | "KeysView" | "ValuesView"
        | "Reversible" | "Container" => Ty::list(arg()),
        "dict" | "Dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "defaultdict"
        | "OrderedDict" => {
            let key = arg();
            Ty::map(key, arg())
        }
        "ItemsView" => {
            let key = arg();
            Ty::list(Ty::tuple(vec![key, arg()]))
        }
        // Often a subclass, so a call makes an instance without saying which
        // class it constructs.
        "type" | "Type" => Ty::callable(Vec::new(), arg()),
        "Awaitable" => Ty::promise(arg()),
        "Coroutine" => {
            arg();
            arg();
            Ty::promise(arg())
        }
        "ContextManager"
        | "AbstractContextManager"
        | "AsyncContextManager"
        | "AbstractAsyncContextManager" => Ty::context(arg()),
        _ => Ty::Unknown,
    }
}

/// `member` of a Python module outside the repository.
pub(super) fn python_member(module: &str, member: &str) -> Ty {
    match module {
        "typing" | "typing_extensions" | "collections" | "collections.abc" | "abc" | "builtins"
        | "copy" | "contextlib" => Ty::Global(member.into()),
        _ => Ty::Unknown,
    }
}

/// A Python base class whose members no call is looked up in.
pub(super) fn plain_base(name: &str) -> bool {
    matches!(name, "object" | "Generic" | "Protocol" | "ABC")
}

/// Whether a text, a number or another primitive can have a member `name`.
pub(super) fn has(name: &str) -> bool {
    const TEXT: &str = " at charAt charCodeAt codePointAt concat endsWith includes indexOf \
        lastIndexOf localeCompare match matchAll normalize padEnd padStart repeat replace \
        replaceAll search slice split startsWith substr substring toLocaleLowerCase \
        toLocaleString toLocaleUpperCase toLowerCase toString toUpperCase trim trimEnd \
        trimStart valueOf toFixed toPrecision toExponential hasOwnProperty length \
        capitalize casefold center count encode decode endswith expandtabs find format \
        format_map index isalnum isalpha isascii isdecimal isdigit isidentifier islower \
        isnumeric isprintable isspace istitle isupper join ljust lower lstrip maketrans \
        partition removeprefix removesuffix rfind rindex rjust rpartition rsplit rstrip \
        splitlines startswith strip swapcase title translate upper zfill hex fromhex \
        bit_length to_bytes from_bytes as_integer_ratio is_integer conjugate real imag \
        numerator denominator ";
    name.starts_with("__") || TEXT.split_ascii_whitespace().any(|t| t == name)
}

impl Evaluation<'_, '_> {
    fn arg(&mut self, file: usize, args: &[Id], i: usize) -> Ty {
        args.get(i).map_or(Ty::Unknown, |&a| self.expr(file, a))
    }

    /// What the function given as argument `i` returns.
    fn returned(&mut self, file: usize, args: &[Id], i: usize) -> Ty {
        match self.arg(file, args, i) {
            f @ (Ty::Function(..) | Ty::Callable(_)) => self.call(&f, file, &[]),
            _ => Ty::Unknown,
        }
    }

    pub(super) fn global_call(&mut self, name: &str, file: usize, args: &[Id]) -> Ty {
        if !self.python(file) {
            return match name {
                "String" => Ty::Text,
                "Number" | "Boolean" | "parseInt" | "parseFloat" | "Symbol" => Ty::Plain,
                _ => Ty::Unknown,
            };
        }
        match name {
            "list" | "set" | "tuple" | "frozenset" | "sorted" | "reversed" | "iter" | "deque" => {
                if args.is_empty() {
                    return Ty::list(Ty::Nothing);
                }
                let values = self.arg(file, args, 0);
                Ty::list(self.each(&values))
            }
            "enumerate" => {
                let values = self.arg(file, args, 0);
                Ty::list(Ty::tuple(vec![Ty::Plain, self.each(&values)]))
            }
            "zip" => {
                let mut items = Vec::new();
                for i in 0..args.len() {
                    let values = self.arg(file, args, i);
                    items.push(self.each(&values));
                }
                Ty::list(Ty::tuple(items))
            }
            "filter" => {
                let values = self.arg(file, args, 1);
                Ty::list(self.each(&values))
            }
            "map" => Ty::list(self.returned(file, args, 0)),
            "next" => {
                let values = self.arg(file, args, 0);
                let item = self.each(&values);
                match args {
                    [_, default] => Ty::any([item, self.expr(file, *default)]),
                    _ => item,
                }
            }
            "min" | "max" => match args {
                [only] => {
                    let values = self.expr(file, *only);
                    self.each(&values)
                }
                _ => self.all(file, args),
            },
            "type" => match (self.arg(file, args, 0), args.len()) {
                (object @ (Ty::Object(_) | Ty::This(_)), 1) => object.turned(),
                _ => Ty::Unknown,
            },
            "copy" | "deepcopy" => {
                let value = self.arg(file, args, 0);
                let hook = format!("__{name}__");
                value.every(|part| self.copied(part, file, &hook))
            }
            "str" | "repr" | "format" | "chr" | "input" => Ty::Text,
            "len" | "int" | "float" | "bool" | "ord" | "hash" | "id" | "isinstance"
            | "issubclass" | "callable" | "hasattr" | "any" | "all" => Ty::Plain,
            _ => Ty::Unknown,
        }
    }

    pub(super) fn method_call(&mut self, on: &Ty, name: &str, file: usize, args: &[Id]) -> Ty {
        if self.python(file) {
            return self.python_method(on, name, file, args);
        }
        match on {
            Ty::Tuple(items) => {
                let list = Ty::list(Ty::any(items.iter().cloned()));
                self.method_call(&list, name, file, args)
            }
            Ty::List(item) => self.js_list(on, item, name, file, args),
            Ty::Set(item) => match name {
                "add" | "difference" | "intersection" => on.clone(),
                "values" | "keys" => Ty::list((**item).clone()),
                "entries" => {
                    let item = (**item).clone();
                    Ty::list(Ty::tuple(vec![item.clone(), item]))
                }
                "has" | "delete" => Ty::Plain,
                "forEach" | "clear" => Ty::Nothing,
                _ => Ty::Unknown,
            },
            Ty::Map(entry) => match name {
                "get" => entry.1.clone(),
                "set" => on.clone(),
                "values" => Ty::list(entry.1.clone()),
                "keys" => Ty::list(entry.0.clone()),
                "entries" => Ty::list(Ty::tuple(vec![entry.0.clone(), entry.1.clone()])),
                "has" | "delete" => Ty::Plain,
                "forEach" | "clear" => Ty::Nothing,
                _ => Ty::Unknown,
            },
            Ty::Promise(value) => match (name, args.len()) {
                ("then", 1) => Ty::promise(self.returned(file, args, 0)),
                ("finally", _) => on.clone(),
                ("catch", _) => {
                    let other = match self.returned(file, args, 0) {
                        Ty::Promise(other) => (*other).clone(),
                        other => other,
                    };
                    Ty::promise(Ty::any([(**value).clone(), other]))
                }
                _ => Ty::Unknown,
            },
            Ty::Text => match name {
                "split" => Ty::list(Ty::Text),
                "slice" | "trim" | "trimStart" | "trimEnd" | "toLowerCase" | "toUpperCase"
                | "replace" | "replaceAll" | "substring" | "padStart" | "padEnd" | "repeat"
                | "concat" | "toString" => Ty::Text,
                _ => Ty::Unknown,
            },
            Ty::Global(global) => self.js_static(global, name, file, args),
            _ => Ty::Unknown,
        }
    }

    fn js_list(&mut self, on: &Ty, item: &Ty, name: &str, file: usize, args: &[Id]) -> Ty {
        match name {
            "filter" | "slice" | "reverse" | "sort" | "toSorted" | "toReversed" | "splice"
            | "values" => on.clone(),
            "concat" => {
                let mut lists = vec![on.clone()];
                for i in 0..args.len() {
                    lists.push(self.arg(file, args, i));
                }
                match Ty::any(lists) {
                    list @ Ty::List(_) => list,
                    _ => Ty::Unknown,
                }
            }
            "find" | "findLast" | "pop" | "shift" | "at" => item.clone(),
            "map" => Ty::list(self.returned(file, args, 0)),
            "flatMap" => {
                let returned = self.returned(file, args, 0);
                Ty::list(returned.every(|r| match r {
                    Ty::List(item) => (**item).clone(),
                    one => one.clone(),
                }))
            }
            "entries" => Ty::list(Ty::tuple(vec![Ty::Plain, item.clone()])),
            "keys" => Ty::list(Ty::Plain),
            "join" => Ty::Text,
            "forEach" => Ty::Nothing,
            "some" | "every" | "includes" | "indexOf" | "push" => Ty::Plain,
            _ => Ty::Unknown,
        }
    }

    fn js_static(&mut self, global: &str, name: &str, file: usize, args: &[Id]) -> Ty {
        let first = self.arg(file, args, 0);
        match (global, name) {
            ("Symbol", "for") => Ty::Plain,
            ("Object", "keys") => Ty::list(Ty::Text),
            ("Object", "freeze") => first,
            ("Object", "values") => first.every(|t| match t {
                Ty::Record(value) => Ty::List(value.clone()),
                Ty::List(_) => t.clone(),
                _ => Ty::Unknown,
            }),
            ("Object", "entries") => first.every(|t| match t {
                Ty::Record(value) => Ty::list(Ty::tuple(vec![Ty::Text, (**value).clone()])),
                _ => Ty::Unknown,
            }),
            ("Array", "from") if args.len() == 1 => Ty::list(self.each(&first)),
            ("Array", "of") => Ty::list(self.all(file, args)),
            ("Promise", "resolve") => Ty::promise(first),
            ("Promise", "all") => {
                let settled = |t: &Ty| match t {
                    Ty::Promise(value) => (**value).clone(),
                    other => other.clone(),
                };
                match &first {
                    Ty::List(item) | Ty::Set(item) => Ty::promise(Ty::list(item.every(settled))),
                    Ty::Tuple(items) => Ty::promise(Ty::tuple(items.iter().map(settled).collect())),
                    _ => Ty::Unknown,
                }
            }
            _ => Ty::Unknown,
        }
    }

    fn python_method(&mut self, on: &Ty, name: &str, file: usize, args: &[Id]) -> Ty {
        match (on, name) {
            (Ty::List(item), "pop" | "popleft") => (**item).clone(),
            (Ty::List(_), "copy" | "difference" | "intersection") => on.clone(),
            (Ty::List(_), "index" | "count") => Ty::Plain,
            (Ty::Map(entry), "get" | "pop" | "setdefault") => match args {
                [_, default] => Ty::any([entry.1.clone(), self.expr(file, *default)]),
                _ => entry.1.clone(),
            },
            (Ty::Map(entry), "values") => Ty::list(entry.1.clone()),
            (Ty::Map(entry), "keys") => Ty::list(entry.0.clone()),
            (Ty::Map(entry), "items") => {
                Ty::list(Ty::tuple(vec![entry.0.clone(), entry.1.clone()]))
            }
            (Ty::Map(entry), "popitem") => Ty::tuple(vec![entry.0.clone(), entry.1.clone()]),
            (Ty::Map(_), "copy") => on.clone(),
            (Ty::Text, "split" | "splitlines" | "rsplit" | "partition" | "rpartition") => {
                Ty::list(Ty::Text)
            }
            (
                Ty::Text,
                "join" | "strip" | "lstrip" | "rstrip" | "lower" | "upper" | "replace" | "format"
                | "title" | "capitalize" | "ljust" | "rjust" | "center" | "expandtabs" | "zfill",
            ) => Ty::Text,
            _ => Ty::Unknown,
        }
    }

    /// Parameter `param` of a function given as argument `arg` of a call
    /// whose first argument is `first`.
    pub(super) fn argument(
        &mut self,
        callee: &Ty,
        file: usize,
        first: Option<Id>,
        arg: usize,
        param: usize,
    ) -> Ty {
        let callback = |ty: Ty| match ty {
            Ty::Callable(f) => f.0.get(param).cloned().unwrap_or(Ty::Unknown),
            _ => Ty::Unknown,
        };
        match callee {
            Ty::Function((file, f), _) => {
                let Some(facts) = self.facts(*file) else {
                    return Ty::Unknown;
                };
                match facts.functions[*f].params.get(arg) {
                    Some(Some(ty)) => callback(self.declared(&facts, *file, *ty, true)),
                    _ => Ty::Unknown,
                }
            }
            Ty::Callable(f) => callback(f.0.get(arg).cloned().unwrap_or(Ty::Unknown)),
            Ty::Class(class) => match self.found(*class, false, false, "constructor", false) {
                f @ Ty::Function(..) => self.argument(&f, file, first, arg, param),
                _ => Ty::Unknown,
            },
            Ty::Global(name) if arg == KEY && param == 0 => {
                match first.filter(|_| matches!(&**name, "sorted" | "min" | "max")) {
                    Some(values) => {
                        let values = self.expr(file, values);
                        self.each(&values)
                    }
                    None => Ty::Unknown,
                }
            }
            Ty::Method(m) => self.callback(&m.0, &m.1, file, first, (arg, param)),
            _ => Ty::Unknown,
        }
    }

    fn callback(
        &mut self,
        on: &Ty,
        name: &str,
        file: usize,
        first: Option<Id>,
        at: (usize, usize),
    ) -> Ty {
        match (on, name, at) {
            (Ty::Tuple(items), ..) => {
                let list = Ty::list(Ty::any(items.iter().cloned()));
                self.callback(&list, name, file, first, at)
            }
            (Ty::List(item), "sort", (KEY, 0)) => (**item).clone(),
            (
                Ty::List(item),
                "map" | "filter" | "forEach" | "find" | "findIndex" | "findLast" | "findLastIndex"
                | "some" | "every" | "flatMap" | "sort" | "toSorted",
                (0, 0),
            )
            | (Ty::List(item), "sort" | "toSorted" | "reduce" | "reduceRight", (0, 1)) => {
                (**item).clone()
            }
            (Ty::Set(item), "forEach", (0, 0 | 1)) => (**item).clone(),
            (Ty::Map(entry), "forEach", (0, 0)) => entry.1.clone(),
            (Ty::Map(entry), "forEach", (0, 1)) => entry.0.clone(),
            (Ty::Promise(value), "then", (0, 0)) => (**value).clone(),
            (Ty::Global(global), "from", (1, 0)) if &**global == "Array" => match first {
                Some(values) => {
                    let values = self.expr(file, values);
                    self.each(&values)
                }
                None => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }
}
