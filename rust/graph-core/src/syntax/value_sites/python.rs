//! Python.
use super::*;

pub(super) fn read(root: Node, src: &str) -> Facts {
    let mut reader = Reader::new(src, false);
    reader.py_children(root, At::module(src.len()));
    reader.finish()
}

fn within(n: Node, at: At) -> At {
    At {
        block: (n.start(), n.end()),
        ..at
    }
}

/// What a decorator tells of the function under it.
#[derive(Default)]
struct Decorators {
    names: Vec<String>,
}

impl Decorators {
    fn last(&self) -> impl Iterator<Item = &str> {
        self.names
            .iter()
            .map(|n| n.rsplit('.').next().unwrap_or(n.as_str()))
    }

    fn any(&self, names: &[&str]) -> bool {
        self.last().any(|n| names.contains(&n))
    }
}

const PROPERTY: &[&str] = &["property", "cached_property", "abstractproperty"];
const CONTEXT: &[&str] = &["contextmanager", "asynccontextmanager"];
const TRANSPARENT: &[&str] = &[
    "staticmethod",
    "classmethod",
    "abstractmethod",
    "override",
    "final",
    "overload",
    "lru_cache",
    "cache",
    "wraps",
];

/// Methods that add elements to a collection.
const GROWS: &[&str] = &[
    "append",
    "appendleft",
    "extend",
    "extendleft",
    "insert",
    "add",
    "update",
    "setdefault",
    "__setitem__",
];

impl<'s> Reader<'s> {
    fn py_children(&mut self, n: Node, at: At) {
        for c in n.children() {
            self.py_visit(c, at);
        }
    }

    // Bind a name in the function (or class body) the statement runs in,
    // or where `global` or `nonlocal` sends it.
    fn py_bind(&mut self, name: &str, from: usize, at: At, value: Value) {
        let scope = self.facts.scopes[at.scope].function;
        if let Some(&to) = self.facts.freed.get(&(scope, name.to_owned())) {
            self.writes.push(Write {
                name: name.to_owned(),
                scope: to,
                binding: Binding {
                    at: from,
                    block: at.block.0..at.block.1,
                    remote: true,
                    narrows: false,
                    value,
                },
            });
            return;
        }
        self.bind(scope, name, from, at.block, value);
    }

    // Whether a definition of `name` here is a member of a class.
    fn py_in_class(&self, name: &str, at: At) -> bool {
        self.facts.scopes[at.scope].class_body
            && !self.facts.freed.contains_key(&(at.scope, name.to_owned()))
    }

    fn py_visit(&mut self, n: Node, at: At) {
        let mut at = at;
        at.depth += 1;
        if at.depth > DEPTH {
            return;
        }
        match n.ty() {
            b"comment" | b"pass_statement" => {}
            b"block" => self.py_children(n, within(n, at)),
            b"if_statement" | b"elif_clause" => {
                if let Some(c) = n.field(b"condition") {
                    self.py_expr(c, at);
                    if let Some(then) = n.field(b"consequence") {
                        self.py_holds(c, at, (then.start(), then.end()));
                    }
                }
                let condition = n.field(b"condition").map(Node::start);
                for c in n.children() {
                    if Some(c.start()) != condition {
                        self.py_visit(c, at);
                    }
                }
            }
            b"assert_statement" => {
                self.py_children(n, at);
                if let Some(c) = n.children().first() {
                    self.py_holds(*c, at, (n.end(), at.block.1));
                }
            }
            b"while_statement" => {
                self.facts.loops.push(n.start()..n.end());
                self.py_children(n, at);
            }
            b"for_statement" => {
                self.facts.loops.push(n.start()..n.end());
                let values = self.py_field(n, b"right", at);
                let value = if n.all_children().iter().any(|c| c.ty() == b"async") {
                    self.add(Expr::Unknown)
                } else {
                    self.add(Expr::Each(values))
                };
                let body = n.field(b"body");
                if let Some(left) = n.field(b"left") {
                    let from = body.map_or(n.end(), Node::start);
                    // Over nothing, the loop leaves the names as they were.
                    let inside = At {
                        block: (n.start(), body.map_or(n.end(), Node::end)),
                        ..at
                    };
                    self.py_pattern(left, inside, value, from);
                }
                for part in [body, n.field(b"alternative")].into_iter().flatten() {
                    self.py_visit(part, at);
                }
            }
            b"with_statement" => {
                for c in n.children() {
                    if c.ty() == b"block" {
                        // Runs whenever the statement does.
                        self.py_children(c, at);
                    } else {
                        let entered_async = n.all_children().iter().any(|t| t.ty() == b"async");
                        self.py_visit(
                            c,
                            At {
                                entered_async,
                                ..at
                            },
                        );
                    }
                }
            }
            b"as_pattern" => {
                let entered = |s: &mut Self, v| s.add(Expr::Enter(v, at.entered_async));
                self.py_as(n, at, entered);
            }
            b"except_clause" | b"except_group_clause" => {
                for c in n.children() {
                    if c.ty() == b"as_pattern" {
                        let caught = |s: &mut Self, v| s.add(Expr::Instance(v));
                        self.py_as(c, within(n, at), caught);
                    } else {
                        self.py_visit(c, at);
                    }
                }
            }
            b"case_clause" => {
                for c in n.children() {
                    if c.ty() == b"case_pattern" {
                        self.py_captures(c, within(n, at));
                    } else {
                        self.py_visit(c, at);
                    }
                }
            }
            b"return_statement" => {
                let value = match n.children().first() {
                    Some(v) => self.py_expr(*v, at),
                    None => self.add(Expr::Nothing),
                };
                if let Some(f) = at.function {
                    self.facts.functions[f].returns.push(value);
                }
            }
            b"global_statement" | b"nonlocal_statement" => {
                let scope = self.facts.scopes[at.scope].function;
                let to = match self.facts.scopes[scope].parent {
                    Some(parent) if n.ty() == b"nonlocal_statement" => parent,
                    _ => 0,
                };
                for c in n.children() {
                    let name = self.text(c).to_owned();
                    self.facts.freed.insert((scope, name), to);
                }
            }
            b"import_statement" => {
                for c in n.children() {
                    let (path, name) = match c.ty() {
                        b"aliased_import" => (c.field(b"name"), c.field(b"alias")),
                        _ => (Some(c), None),
                    };
                    let Some(path) = path.map(|p| self.text(p)) else {
                        continue;
                    };
                    // `import a.b` binds `a`.
                    let (name, module) = match name {
                        Some(name) => (self.text(name), path),
                        None => {
                            let first = path.split('.').next().unwrap_or(path);
                            (first, first)
                        }
                    };
                    let value = Value::Import {
                        module: module.to_owned(),
                        member: None,
                    };
                    self.py_bind(name, n.end(), at, value);
                }
            }
            b"import_from_statement" => {
                let module = n.field(b"module_name");
                let path = module.map(|m| self.text(m)).unwrap_or_default();
                for c in n.children() {
                    if module.is_some_and(|m| m.start() == c.start()) {
                        continue;
                    }
                    let (member, name) = match c.ty() {
                        b"wildcard_import" => {
                            self.facts.stars.push(n.end());
                            continue;
                        }
                        b"aliased_import" => (c.field(b"name"), c.field(b"alias")),
                        b"dotted_name" => (Some(c), Some(c)),
                        _ => continue,
                    };
                    if let Some((member, name)) = member.zip(name) {
                        let value = Value::Import {
                            module: path.to_owned(),
                            member: Some(self.text(member).to_owned()),
                        };
                        self.py_bind(self.text(name), n.end(), at, value);
                    }
                }
            }
            b"function_definition" => self.py_definition(n, at, &Decorators::default()),
            b"class_definition" => {
                self.py_class(n, at);
            }
            b"decorated_definition" => {
                let mut decorators = Decorators::default();
                let mut values = Vec::new();
                for c in n.children() {
                    if c.ty() != b"decorator" {
                        continue;
                    }
                    if let Some(d) = c.children().into_iter().find(|d| d.ty() != b"comment") {
                        values.push(self.py_expr(d, at));
                        let named = d.field(b"function").unwrap_or(d);
                        decorators.names.push(self.text(named).to_owned());
                    }
                }
                if let Some(d) = n.field(b"definition") {
                    let named = d.field(b"name").map_or(d.start(), Node::start);
                    let decorated = (n.start()..d.start(), named);
                    if d.ty() == b"function_definition" {
                        self.facts.headers.push(decorated);
                        self.py_definition(d, at, &decorators);
                    } else {
                        self.facts.class_decorators.push(decorated);
                        if let Some(class) = self.py_class(d, at) {
                            self.facts.classes[class].decorators = values;
                        }
                    }
                }
            }
            b"module"
            | b"expression_statement"
            | b"else_clause"
            | b"finally_clause"
            | b"try_statement"
            | b"with_clause"
            | b"with_item"
            | b"match_statement"
            | b"raise_statement"
            | b"if_clause"
            | b"delete_statement"
            | b"interpolation"
            | b"format_specifier"
            | b"format_expression" => self.py_children(n, at),
            _ => {
                self.py_expr(n, at);
            }
        }
    }

    // `value as target`, the target bound to what `make` makes of it.
    fn py_as(&mut self, n: Node, at: At, make: impl Fn(&mut Self, Id) -> Id) {
        let parts = n.children();
        let Some(value) = parts.first() else { return };
        let value = self.py_expr(*value, at);
        let target = n.field(b"alias").or_else(|| parts.get(1).copied());
        if let Some(t) = target.and_then(|t| t.children().into_iter().next().or(Some(t))) {
            let value = make(self, value);
            self.py_pattern(t, at, value, n.end());
        }
    }

    fn py_captures(&mut self, n: Node, at: At) {
        let mut stack = vec![n];
        while let Some(c) = stack.pop() {
            if c.ty() == b"identifier" {
                let name = self.text(c);
                self.py_bind(name, n.end(), at, Value::Opaque);
            }
            stack.extend(c.children());
        }
    }

    fn py_holds(&mut self, condition: Node, at: At, block: (usize, usize)) {
        let mut stack = vec![condition];
        while let Some(c) = stack.pop() {
            match c.ty() {
                b"parenthesized_expression" => stack.extend(c.children()),
                b"boolean_operator" => {
                    if c.field(b"operator").is_some_and(|o| o.ty() == b"and") {
                        stack.extend(c.field(b"left"));
                        stack.extend(c.field(b"right"));
                    }
                }
                b"call" => {
                    if let Some(tested) = self.holds(c, at, block) {
                        self.builtins.push((tested, "isinstance", at.scope));
                    }
                }
                _ => {}
            }
        }
    }

    // The text of a string written without a prefix.
    fn py_quoted(&self, n: Node) -> Option<&'s str> {
        let text = self.text(n);
        (n.ty() == b"string" && text.starts_with(['"', '\'']))
            .then(|| text.trim_matches(['"', '\'']))
    }

    // Code in a class body that declares members it does not name.
    fn py_unnamed(&mut self, at: At, value: Option<Id>) {
        let body = self.facts.scopes[at.scope].class_body;
        if let Some((class, _)) = at.this.filter(|_| body) {
            self.facts.classes[class].computed.push(Computed {
                is_static: false,
                origin: Origin::Body,
                key: None,
                value,
            });
        }
    }

    fn py_field(&mut self, n: Node, field: &[u8], at: At) -> Id {
        match n.field(field) {
            Some(v) => self.py_expr(v, at),
            None => self.add(Expr::Unknown),
        }
    }

    fn py_pattern(&mut self, n: Node, at: At, value: Id, from: usize) {
        let mut at = at;
        at.depth += 1;
        if at.depth > DEPTH {
            return;
        }
        match n.ty() {
            b"identifier" => {
                let name = self.text(n);
                self.py_bind(name, from, at, Value::Init(value));
            }
            b"pattern_list" | b"tuple_pattern" | b"list_pattern" | b"expression_list"
            | b"tuple" | b"list" => {
                let mut splat = false;
                for (i, c) in n.children().into_iter().enumerate() {
                    if c.ty() == b"list_splat_pattern" || c.ty() == b"list_splat" {
                        splat = true;
                        let rest = self.add(Expr::Slice(value));
                        for c in c.children() {
                            self.py_pattern(c, at, rest, from);
                        }
                        continue;
                    }
                    let part = if splat {
                        self.add(Expr::Unknown)
                    } else {
                        self.add(Expr::Item(value, i))
                    };
                    self.py_pattern(c, at, part, from);
                }
            }
            b"parenthesized_expression" => {
                for c in n.children() {
                    self.py_pattern(c, at, value, from);
                }
            }
            b"attribute" => self.py_target(n, at, Value::Init(value)),
            b"subscript" => {
                let object = n.field(b"value").map(|v| self.text(v));
                if matches!(object, Some("locals()" | "vars()")) {
                    let index = n.children().into_iter().nth(1);
                    let name = index.and_then(|i| self.py_quoted(i));
                    match (name, at.this) {
                        (Some(name), Some((class, _))) if self.py_in_class(name, at) => {
                            self.member(class, name, true, Value::Opaque);
                        }
                        _ => self.py_unnamed(at, Some(value)),
                    }
                }
                match self.py_field(n, b"value", at) {
                    // `xs[1:2] = ys` adds what `ys` holds.
                    object if n.children().iter().any(|c| c.ty() == b"slice") => {
                        self.grown.push((object, None))
                    }
                    object => self.grown.push((object, Some(value))),
                }
                for c in n.children().into_iter().skip(1) {
                    self.py_visit(c, at);
                }
            }
            _ => {}
        }
    }

    // `self.name = value` writes a member of the class; through any other
    // object, one of an unknown class.
    fn py_target(&mut self, n: Node, at: At, value: Value) {
        let Some((object, name)) = n.field(b"object").zip(n.field(b"attribute")) else {
            return;
        };
        let name = self.text(name);
        match self.py_receiver(object, at) {
            Some((class, is_static)) => {
                let initializer = at
                    .function
                    .map(|f| &self.facts.functions[f])
                    .is_some_and(|f| f.name == "__init__" && f.class == Some(class));
                let origin = if initializer {
                    Origin::Initializer
                } else {
                    Origin::Method
                };
                self.member_from(origin, class, name, is_static, value);
            }
            None => {
                let object = self.py_expr(object, at);
                self.rewrite(name.to_owned(), Some(object));
            }
        }
    }

    // The class a name bound as a method's own receiver stands for.
    fn py_receiver(&self, n: Node, at: At) -> Option<(Id, bool)> {
        if n.ty() != b"identifier" {
            return None;
        }
        let name = self.text(n);
        let mut scope = Some(at.scope);
        while let Some(s) = scope {
            let s = &self.facts.scopes[s];
            if let Some(b) = s.values.get(name).and_then(|b| b.first()) {
                return match b.value {
                    Value::Init(e) => match self.facts.exprs[e] {
                        Expr::This(class) => Some((class, false)),
                        Expr::ThisClass(class) => Some((class, true)),
                        _ => None,
                    },
                    _ => None,
                };
            }
            scope = s.parent;
        }
        None
    }

    fn py_definition(&mut self, n: Node, at: At, decorators: &Decorators) {
        let f = self.py_function(n, at, decorators);
        // `@name.setter` adds to the property of that name.
        if decorators.any(&["setter", "deleter", "getter"]) {
            return;
        }
        let Some(name) = n.field(b"name").map(|n| self.text(n)) else {
            return;
        };
        self.py_bind(name, n.end(), at, Value::Function(f));
        if self.py_in_class(name, at) {
            if let Some((class, _)) = at.this {
                self.member(class, name, false, Value::Function(f));
            }
        }
    }

    fn py_function(&mut self, n: Node, at: At, decorators: &Decorators) -> Id {
        let member = self.facts.scopes[at.scope].class_body;
        let name = n.field(b"name");
        let called = name.map(|n| self.text(n)).unwrap_or_default();
        let on_class = decorators.any(&["classmethod"])
            || matches!(
                called,
                "__new__" | "__init_subclass__" | "__class_getitem__"
            );
        let scope = self.scope(at.scope, true, false);
        let id = self.facts.functions.len();
        let transparent = |n: &str| {
            [PROPERTY, CONTEXT, TRANSPARENT]
                .iter()
                .any(|known| known.contains(&n))
        };
        self.facts.functions.push(Function {
            name: called.to_owned(),
            name_at: name.map_or(n.start(), Node::start),
            class: at.this.filter(|_| member).map(|t| t.0),
            is_async: n.all_children().iter().any(|c| c.ty() == b"async"),
            property: decorators.any(PROPERTY),
            context_manager: decorators.any(CONTEXT),
            bodyless: decorators.any(&["overload"]),
            on_class: member && on_class,
            decorated: decorators.last().any(|n| !transparent(n)),
            ..Function::default()
        });
        let body = n.field(b"body").map_or(n.end(), Node::start);
        let named = name.map_or(n.start(), Node::start);
        self.facts.headers.push((n.start()..body, named));
        let range = (n.start(), n.end());
        let inner = At {
            scope,
            this: match at.this {
                Some((class, _)) if member => Some((class, on_class)),
                this => this,
            },
            this_type: None,
            function: Some(id),
            block: range,
            body: range,
            entered_async: false,
            depth: at.depth + 1,
        };
        let receiver = inner
            .this
            .filter(|_| member && !decorators.any(&["staticmethod"]));
        let params = n.field(b"parameters").map(Node::children);
        self.py_parameters(params.unwrap_or_default(), id, at, inner, receiver);
        // `def f(self: T) -> T` returns what it is called on.
        let annotated = n.field(b"parameters").and_then(|p| {
            let first = p.children().into_iter().next()?;
            first.field(b"type").map(|t| self.text(t))
        });
        let result = n.field(b"return_type").map(|t| {
            let text = self.text(t);
            if receiver.is_some_and(|r| !r.1) && annotated == Some(text) {
                self.ty(Type::This)
            } else {
                self.py_type(text, at.scope)
            }
        });
        self.facts.functions[id].result = result;
        if let Some(body) = n.field(b"body") {
            self.py_children(body, within(body, inner));
        }
        id
    }

    fn py_parameters(
        &mut self,
        params: Vec<Node>,
        function: Id,
        outer: At,
        at: At,
        receiver: Option<(Id, bool)>,
    ) {
        let mut types = Vec::new();
        let mut receiver = receiver;
        for p in params {
            let pattern = match p.ty() {
                b"identifier" | b"list_splat_pattern" | b"dictionary_splat_pattern" => Some(p),
                b"typed_parameter" => p.children().into_iter().next(),
                b"default_parameter" | b"typed_default_parameter" => p.field(b"name"),
                _ => None,
            };
            if let Some(v) = p.field(b"value") {
                self.py_expr(v, outer);
            }
            let Some(pattern) = pattern else { continue };
            let ty = p
                .field(b"type")
                .map(|t| self.py_type(self.text(t), outer.scope));
            let (name, ty) = match pattern.ty() {
                b"list_splat_pattern" => {
                    let ty = ty.map(|t| self.ty(Type::List(t)));
                    (pattern.children().into_iter().next(), ty)
                }
                b"dictionary_splat_pattern" => {
                    let ty = ty.map(|t| {
                        let key = self.ty(Type::Text);
                        self.ty(Type::Named {
                            path: "dict".into(),
                            args: vec![key, t],
                            scope: 0,
                        })
                    });
                    (pattern.children().into_iter().next(), ty)
                }
                _ => (Some(pattern), ty),
            };
            let value = match (receiver.take(), ty) {
                (Some((class, true)), _) => Value::Init(self.add(Expr::ThisClass(class))),
                (Some((class, false)), _) => Value::Init(self.add(Expr::This(class))),
                (None, Some(ty)) => Value::Typed(ty),
                (None, None) => Value::Opaque,
            };
            if let Some(name) = name {
                let name = self.text(name);
                self.bind(at.scope, name, at.block.0, at.block, value);
            }
            types.push(ty);
        }
        self.facts.functions[function].params = types;
    }

    fn py_class(&mut self, n: Node, at: At) -> Option<Id> {
        let name = n.field(b"name")?;
        let class = self.class(self.text(name), name.start(), ClassKind::Class);
        for c in n
            .field(b"superclasses")
            .map(Node::children)
            .unwrap_or_default()
        {
            match c.ty() {
                b"comment" => {}
                // A metaclass or an unpacked list of bases.
                b"keyword_argument" => {
                    if let Some(v) = c.field(b"value") {
                        let value = self.py_expr(v, at);
                        if c.field(b"name")
                            .is_some_and(|n| self.text(n) == "metaclass")
                        {
                            self.facts.classes[class].metaclass = Some(value);
                        }
                    }
                }
                _ => {
                    let base = self.py_expr(c, at);
                    self.facts.classes[class].bases.push(Base::Value(base));
                }
            }
        }
        let name = self.text(name);
        self.py_bind(name, n.end(), at, Value::Class(class));
        if self.py_in_class(name, at) {
            if let Some((outer, _)) = at.this {
                self.member(outer, name, true, Value::Class(class));
            }
        }
        if let Some(body) = n.field(b"body") {
            let inner = At {
                scope: self.scope(at.scope, true, true),
                this: Some((class, true)),
                function: None,
                ..within(body, at)
            };
            self.py_children(body, inner);
        }
        Some(class)
    }

    fn py_assignment(&mut self, n: Node, at: At) -> Id {
        let ty = n
            .field(b"type")
            .map(|t| self.py_type(self.text(t), at.scope));
        let value = n.field(b"right").map(|r| self.py_expr(r, at));
        let result = value.unwrap_or_else(|| self.add(Expr::Unknown));
        let Some(left) = n.field(b"left") else {
            return result;
        };
        let written = |ty: Option<Id>| ty.map_or(Value::Init(result), Value::Typed);
        match left.ty() {
            b"identifier" => {
                let name = self.text(left);
                self.py_bind(name, n.end(), at, written(ty));
                if let Some((class, _)) = at.this.filter(|_| self.py_in_class(name, at)) {
                    self.member(class, name, true, written(ty));
                }
            }
            b"attribute" => self.py_target(left, at, written(ty)),
            _ => self.py_pattern(left, at, result, n.end()),
        }
        result
    }

    fn py_expr(&mut self, n: Node, at: At) -> Id {
        let mut at = at;
        at.depth += 1;
        if at.depth > DEPTH {
            return self.add(Expr::Unknown);
        }
        let expr = match n.ty() {
            b"identifier" => Expr::Name {
                name: self.text(n).to_owned(),
                scope: at.scope,
                at: n.start(),
            },
            b"none" => Expr::Nothing,
            b"integer" | b"float" | b"true" | b"false" => Expr::Plain,
            b"string" | b"concatenated_string" => {
                self.py_children(n, at);
                Expr::Text
            }
            b"parenthesized_expression" | b"type" => {
                let inner = n.children().into_iter().find(|c| c.ty() != b"comment");
                return match inner {
                    Some(c) => self.py_expr(c, at),
                    None => self.add(Expr::Unknown),
                };
            }
            b"assignment" => return self.py_assignment(n, at),
            b"augmented_assignment" => {
                self.py_field(n, b"right", at);
                if let Some(left) = n.field(b"left") {
                    // `+=` keeps a list a list; what else it makes is not
                    // known.
                    match left.ty() {
                        b"identifier" => {
                            let old = self.py_expr(left, at);
                            self.grown.push((old, None));
                            let value = self.add(Expr::Slice(old));
                            self.py_pattern(left, at, value, n.end());
                        }
                        _ => {
                            let old = self.py_expr(left, at);
                            self.grown.push((old, None));
                        }
                    }
                }
                Expr::Unknown
            }
            b"named_expression" => {
                let value = self.py_field(n, b"value", at);
                if let Some(name) = n.field(b"name") {
                    self.py_pattern(name, at, value, n.end());
                }
                return value;
            }
            b"conditional_expression" => {
                let parts = n.children();
                let ids: Vec<Id> = (parts.iter().enumerate())
                    .map(|(i, c)| self.py_expr(*c, if i == 1 { at } else { within(*c, at) }))
                    .collect();
                match (ids.as_slice(), parts.as_slice()) {
                    ([then, _, other], [body, test, _]) => {
                        let either = vec![*then, *other];
                        self.py_holds(*test, at, (body.start(), body.end()));
                        Expr::OneOf(either)
                    }
                    _ => Expr::Unknown,
                }
            }
            b"boolean_operator" => {
                let l = self.py_field(n, b"left", at);
                let r = match n.field(b"right") {
                    Some(right) => self.py_expr(right, within(right, at)),
                    None => self.add(Expr::Unknown),
                };
                if n.field(b"operator").is_some_and(|o| o.ty() == b"and") {
                    if let Some((left, right)) = n.field(b"left").zip(n.field(b"right")) {
                        self.py_holds(left, at, (right.start(), right.end()));
                    }
                    Expr::And(l, r)
                } else {
                    Expr::OneOf(vec![l, r])
                }
            }
            b"comparison_operator" | b"not_operator" => {
                self.py_children(n, at);
                Expr::Plain
            }
            b"binary_operator" => {
                let l = self.py_field(n, b"left", at);
                let r = self.py_field(n, b"right", at);
                let text = |id: Id| matches!(self.facts.exprs[id], Expr::Text);
                match n.field(b"operator").map(Node::ty) {
                    Some(b"+" | b"%") if text(l) || text(r) => Expr::Text,
                    _ => Expr::Unknown,
                }
            }
            b"await" => match n.children().first() {
                Some(c) => Expr::Await(self.py_expr(*c, at)),
                None => Expr::Unknown,
            },
            b"yield" => {
                if let Some(f) = at.function {
                    self.facts.functions[f].generator = true;
                }
                self.py_children(n, at);
                Expr::Unknown
            }
            b"list" | b"set" => Expr::List(self.py_items(n, at)),
            b"tuple" | b"expression_list" => {
                let splat = n.children().iter().any(|c| c.ty() == b"list_splat");
                let items = self.py_items(n, at);
                if splat {
                    Expr::List(items)
                } else {
                    Expr::Tuple(items)
                }
            }
            b"dictionary" => {
                let mut pairs = Vec::new();
                for c in n.children() {
                    if c.ty() == b"pair" {
                        let k = self.py_field(c, b"key", at);
                        pairs.push((k, self.py_field(c, b"value", at)));
                    } else if c.ty() != b"comment" {
                        self.py_children(c, at);
                        let unknown = self.add(Expr::Unknown);
                        pairs.push((unknown, unknown));
                    }
                }
                Expr::Dict(pairs)
            }
            b"list_comprehension"
            | b"set_comprehension"
            | b"generator_expression"
            | b"dictionary_comprehension" => self.py_comprehension(n, at),
            b"lambda" => Expr::Function(self.py_lambda(n, at, None)),
            b"attribute" => {
                let object = self.py_field(n, b"object", at);
                let name = n.field(b"attribute").map(|a| self.text(a));
                Expr::Member(object, name.unwrap_or_default().to_owned())
            }
            b"subscript" => {
                let object = self.py_field(n, b"value", at);
                let mut keys = n
                    .children()
                    .into_iter()
                    .skip(1)
                    .filter(|c| c.ty() != b"comment");
                let key = keys.next();
                for k in key.into_iter().chain(keys) {
                    self.py_expr(k, at);
                }
                match key.map(|k| (k.ty(), self.text(k))) {
                    Some((b"slice", _)) => Expr::Slice(object),
                    Some((b"integer", i)) => Expr::Index(object, i.parse().ok()),
                    _ => Expr::Index(object, None),
                }
            }
            b"call" => return self.py_call(n, at),
            _ => {
                self.py_children(n, at);
                Expr::Unknown
            }
        };
        self.add(expr)
    }

    fn py_items(&mut self, n: Node, at: At) -> Vec<Id> {
        let mut items = Vec::new();
        for c in n.children() {
            if c.ty() == b"list_splat" {
                for v in c.children() {
                    let v = self.py_expr(v, at);
                    items.push(self.add(Expr::Each(v)));
                }
            } else if c.ty() != b"comment" {
                items.push(self.py_expr(c, at));
            }
        }
        items
    }

    fn py_comprehension(&mut self, n: Node, at: At) -> Expr {
        self.facts.loops.push(n.start()..n.end());
        let inner = At {
            scope: self.scope(at.scope, false, false),
            ..within(n, at)
        };
        let mut first = true;
        for c in n.children() {
            match c.ty() {
                b"for_in_clause" => {
                    let from = if first { at } else { inner };
                    first = false;
                    let values = self.py_field(c, b"right", from);
                    let value = if c.all_children().iter().any(|c| c.ty() == b"async") {
                        self.add(Expr::Unknown)
                    } else {
                        self.add(Expr::Each(values))
                    };
                    if let Some(left) = c.field(b"left") {
                        self.py_comprehended(left, inner, value);
                    }
                }
                b"if_clause" => {
                    self.py_children(c, inner);
                    if let (Some(test), Some(body)) = (c.children().first(), n.field(b"body")) {
                        self.py_holds(*test, inner, (body.start(), body.end()));
                    }
                }
                _ => {}
            }
        }
        let Some(body) = n.field(b"body") else {
            return Expr::Unknown;
        };
        if body.ty() == b"pair" {
            let k = self.py_field(body, b"key", inner);
            return Expr::Dict(vec![(k, self.py_field(body, b"value", inner))]);
        }
        Expr::List(vec![self.py_expr(body, inner)])
    }

    // A comprehension's own variables, which its scope alone holds.
    fn py_comprehended(&mut self, n: Node, at: At, value: Id) {
        if n.ty() == b"identifier" {
            let name = self.text(n);
            self.bind(at.scope, name, at.block.0, at.block, Value::Init(value));
            return;
        }
        for (i, c) in n.children().into_iter().enumerate() {
            let part = if matches!(c.ty(), b"list_splat_pattern" | b"list_splat") {
                self.add(Expr::Unknown)
            } else {
                self.add(Expr::Item(value, i))
            };
            self.py_comprehended(c, at, part);
        }
    }

    fn py_lambda(&mut self, n: Node, at: At, context: Option<(Id, Option<Id>, usize)>) -> Id {
        let scope = self.scope(at.scope, true, false);
        let id = self.facts.functions.len();
        self.facts.functions.push(Function {
            name_at: n.start(),
            ..Function::default()
        });
        let range = (n.start(), n.end());
        let inner = At {
            scope,
            function: Some(id),
            block: range,
            body: range,
            ..at
        };
        let params = n
            .field(b"parameters")
            .map(Node::children)
            .unwrap_or_default();
        self.facts.functions[id].params = vec![None; params.len()];
        for (param, p) in params.into_iter().enumerate() {
            if let Some(v) = p.field(b"value") {
                self.py_expr(v, at);
            }
            let name = p.field(b"name").unwrap_or(p);
            let value = match context {
                Some((callee, first, arg)) if name.ty() == b"identifier" => {
                    Value::Init(self.add(Expr::Argument {
                        callee,
                        first,
                        arg,
                        param,
                    }))
                }
                _ => Value::Opaque,
            };
            let name = self.text(name).trim_start_matches('*');
            self.bind(scope, name, range.0, range, value);
        }
        if let Some(body) = n.field(b"body") {
            let value = self.py_expr(body, inner);
            self.facts.functions[id].returns.push(value);
        }
        id
    }

    fn py_call(&mut self, n: Node, at: At) -> Id {
        let Some(function) = n.field(b"function") else {
            self.py_children(n, at);
            return self.add(Expr::Unknown);
        };
        let callee = self.py_expr(function, at);
        let name = match function.ty() {
            b"identifier" => Some(function),
            b"attribute" => function.field(b"attribute"),
            _ => None,
        };
        if let Some(name) = name {
            self.call(name, callee, true);
            if let Some(f) = at.function.filter(|_| self.text(name) == "__init__") {
                self.facts.functions[f].initializes = true;
            }
        }
        let list = n.field(b"arguments");
        let mut args = Vec::new();
        let mut nodes = Vec::new();
        let mut spread = false;
        // `default=` of `min` or `max`, or what may be one.
        let mut default = None;
        match list {
            Some(list) if list.ty() == b"argument_list" => {
                for a in list.children() {
                    let (value, arg) = match a.ty() {
                        b"comment" => continue,
                        b"list_splat" | b"dictionary_splat" => {
                            self.py_children(a, at);
                            let unknown = self.add(Expr::Unknown);
                            if a.ty() == b"dictionary_splat" {
                                default = Some(unknown);
                            } else if !spread {
                                // It stands for any number of arguments.
                                args.push(unknown);
                            }
                            spread = true;
                            continue;
                        }
                        b"keyword_argument" => {
                            let key = a.field(b"name").is_some_and(|n| self.text(n) == "key");
                            (a.field(b"value"), key.then_some(KEY))
                        }
                        _ => (Some(a), Some(args.len()).filter(|_| !spread)),
                    };
                    let Some(value) = value else { continue };
                    let context = arg.map(|arg| (callee, args.first().copied(), arg));
                    let id = if value.ty() == b"lambda" {
                        let f = self.py_lambda(value, at, context);
                        self.add(Expr::Function(f))
                    } else {
                        self.py_expr(value, at)
                    };
                    let keyword = a.field(b"name").filter(|_| a.ty() == b"keyword_argument");
                    if keyword.is_some_and(|n| self.text(n) == "default") {
                        default = Some(id);
                    }
                    if arg.is_some_and(|a| a != KEY) {
                        args.push(id);
                        nodes.push(value);
                    }
                }
            }
            Some(generator) => args.push(self.py_expr(generator, at)),
            None => {}
        }
        if let Expr::Member(object, name) = &self.facts.exprs[callee] {
            if GROWS.contains(&name.as_str()) {
                let added = match (name.as_str(), &args[..]) {
                    _ if nodes.len() != args.len() => None,
                    ("append" | "appendleft" | "add", [v]) | ("insert" | "__setitem__", [_, v]) => {
                        Some(*v)
                    }
                    _ => None,
                };
                self.grown.push((*object, added));
            }
        }
        let called = self.text(function);
        match called {
            "setattr" => {
                if let [_, name, ..] = nodes.as_slice() {
                    if let Some(name) = self.py_quoted(*name) {
                        self.rewrite(name.to_owned(), args.first().copied());
                    } else if let Some(&object) = args.first() {
                        self.rekeyed.push((object, args.get(2).copied()));
                    }
                }
            }
            "exec" | "locals().update" | "vars().update" => self.py_unnamed(at, None),
            "super" => {
                let own = |class: Id| {
                    nodes.is_empty() || self.text(nodes[0]) == self.facts.classes[class].name
                };
                let expr = match at.this.filter(|(class, _)| own(*class)) {
                    Some((class, is_static)) => Expr::Super { class, is_static },
                    None => Expr::Unknown,
                };
                let read = self.add(expr);
                self.builtins.push((read, "super", at.scope));
                return read;
            }
            "isinstance" => {
                if let ([value, _], [_, class]) = (nodes.as_slice(), args.as_slice()) {
                    let tested = match value.ty() {
                        b"identifier" => Some((*value, Some(n))),
                        b"attribute" => value.field(b"attribute").map(|a| (a, None)),
                        _ => None,
                    };
                    if let Some((name, variable)) = tested {
                        self.narrow(self.text(name), variable, at, *class);
                    }
                }
            }
            "cast" | "typing.cast" | "t.cast" => {
                if let [ty, _] = nodes.as_slice() {
                    let ty = self.py_type(self.text(*ty), at.scope);
                    let read = self.add(Expr::Typed(ty));
                    let from = match called {
                        "typing.cast" => "typing",
                        "t.cast" => "t",
                        _ => "cast",
                    };
                    self.builtins.push((read, from, at.scope));
                    return read;
                }
            }
            _ => {}
        }
        let result = self.add(Expr::Call { callee, args });
        match default {
            Some(default) if matches!(called, "min" | "max" | "builtins.min" | "builtins.max") => {
                self.add(Expr::OneOf(vec![result, default]))
            }
            _ => result,
        }
    }

    /// An annotation, quoted or not.
    fn py_type(&mut self, text: &str, scope: Id) -> Id {
        let mut parser = Annotation {
            rest: text,
            scope,
            depth: 0,
        };
        let ty = parser.union(self);
        if parser.rest.trim().is_empty() {
            ty
        } else {
            self.ty(Type::Unknown)
        }
    }
}

/// The type expressions annotations are written in. Read from the text, as
/// a quoted one has no nodes of its own.
struct Annotation<'t> {
    rest: &'t str,
    scope: Id,
    depth: usize,
}

impl<'t> Annotation<'t> {
    fn eat(&mut self, token: char) -> bool {
        self.rest = self.rest.trim_start();
        match self.rest.strip_prefix(token) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn union(&mut self, out: &mut Reader) -> Id {
        self.depth += 1;
        if self.depth > 32 {
            // What is left unread makes the whole annotation unknown.
            return out.ty(Type::Unknown);
        }
        let mut items = vec![self.one(out)];
        while self.eat('|') {
            items.push(self.one(out));
        }
        self.depth -= 1;
        match items.as_slice() {
            [only] => *only,
            _ => out.ty(Type::Union(items)),
        }
    }

    fn list(&mut self, close: char, out: &mut Reader) -> Vec<Id> {
        let mut items = Vec::new();
        while !self.eat(close) {
            let before = self.rest.len();
            items.push(self.union(out));
            self.eat(',');
            if self.rest.len() == before {
                break;
            }
        }
        items
    }

    fn one(&mut self, out: &mut Reader) -> Id {
        self.rest = self.rest.trim_start();
        for quote in ["\"\"\"", "'''", "\"", "'"] {
            let Some((text, rest)) = self
                .rest
                .strip_prefix(quote)
                .and_then(|r| r.split_once(quote))
            else {
                continue;
            };
            self.rest = rest;
            let mut inner = Annotation {
                rest: text,
                scope: self.scope,
                depth: self.depth,
            };
            let ty = inner.union(out);
            return if inner.rest.trim().is_empty() {
                ty
            } else {
                out.ty(Type::Unknown)
            };
        }
        if self.eat('[') {
            // A `Callable`'s parameters.
            let items = self.list(']', out);
            return out.ty(Type::Tuple(items));
        }
        if self.eat('(') {
            let ty = self.union(out);
            self.eat(')');
            return ty;
        }
        let end = self
            .rest
            .find(|c: char| c != '_' && c != '.' && !c.is_alphanumeric())
            .unwrap_or(self.rest.len());
        let (path, rest) = self.rest.split_at(end);
        self.rest = rest;
        let last = path.rsplit('.').next().unwrap_or(path);
        if self.rest.trim_start().starts_with('[') {
            if last == "Literal" {
                let end = self.rest.find(']').map_or(self.rest.len(), |i| i + 1);
                self.rest = &self.rest[end..];
                return out.ty(Type::Text);
            }
            self.eat('[');
            let mut args = self.list(']', out);
            let unknown = out.ty(Type::Unknown);
            let first = args.first().copied().unwrap_or(unknown);
            let ty = match last {
                "Optional" | "Union" => Type::Union(args),
                "ClassVar" | "Final" | "Annotated" | "Required" | "NotRequired" | "ReadOnly" => {
                    return first;
                }
                "Callable" => {
                    let params = match &out.facts.types[first] {
                        Type::Tuple(params) => params.clone(),
                        _ => Vec::new(),
                    };
                    let result = args.get(1).copied().unwrap_or(unknown);
                    Type::Function { params, result }
                }
                "Tuple" | "tuple" => {
                    let repeats = args.get(1).is_some_and(|a| {
                        matches!(&out.facts.types[*a], Type::Named { path, .. } if path == "...")
                    });
                    if repeats {
                        Type::List(first)
                    } else {
                        Type::Tuple(std::mem::take(&mut args))
                    }
                }
                _ => Type::Named {
                    path: path.to_owned(),
                    args,
                    scope: self.scope,
                },
            };
            return out.ty(ty);
        }
        let ty = match last {
            "" if path != "..." => Type::Unknown,
            "None" | "NoReturn" | "Never" => Type::Nothing,
            "str" => Type::Text,
            "int" | "float" | "bool" | "bytes" | "complex" => Type::Plain,
            "Self" => Type::This,
            _ => Type::Named {
                path: path.to_owned(),
                args: Vec::new(),
                scope: self.scope,
            },
        };
        out.ty(ty)
    }
}
