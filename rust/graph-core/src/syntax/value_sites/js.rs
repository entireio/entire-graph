//! JavaScript and TypeScript.
use super::*;

pub(super) fn read(root: Node, src: &str, typed: bool) -> Facts {
    let mut reader = Reader::new(src, typed);
    reader.js_children(root, At::module(src.len()));
    reader.js_exports(root);
    reader.finish()
}

/// What a function literal is handed to, which types its parameters.
#[derive(Clone, Copy)]
enum Context {
    None,
    Argument {
        callee: Id,
        first: Option<Id>,
        arg: usize,
    },
    Declared(Id),
}

fn is_function(n: Node) -> bool {
    matches!(
        n.ty(),
        b"arrow_function" | b"function_expression" | b"function" | b"generator_function"
    )
}

fn has(n: Node, token: &[u8]) -> bool {
    n.all_children().iter().any(|c| c.ty() == token)
}

/// The name a class member is declared under, when one is written.
fn member_name<'s>(n: Node, src: &'s str) -> Option<&'s str> {
    let n = match n.ty() {
        b"computed_property_name" => n.children().into_iter().find(|c| c.ty() == b"string")?,
        _ => n,
    };
    Some(src.get(n.start()..n.end())?.trim_matches(['"', '\'']))
}

fn within(n: Node, at: At) -> At {
    At {
        block: (n.start(), n.end()),
        ..at
    }
}

/// Methods that add elements to a collection.
/// The longest text kept as a name that a member can have.
const WORD: usize = 64;
const GROWS: &[&str] = &["push", "unshift", "splice", "fill", "set", "add"];

impl<'s> Reader<'s> {
    // The names the module's own `export` statements export unchanged.
    fn js_exports(&mut self, root: Node) {
        let mut names = HashSet::new();
        let mut module = false;
        for n in root.children() {
            module |= n.ty() == b"import_statement";
            if n.ty() != b"export_statement" {
                continue;
            }
            // `export = value` is CommonJS.
            module |= !has(n, b"=");
            let mut todo = Vec::new();
            for c in n.children() {
                match c.ty() {
                    b"export_clause" if n.field(b"source").is_none() => {
                        for spec in c.children() {
                            if let Some(name) = spec.field(b"name") {
                                let alias = spec.field(b"alias").unwrap_or(name);
                                if self.text(alias) == self.text(name) {
                                    names.insert(self.text(name).to_owned());
                                }
                            }
                        }
                    }
                    _ => todo.extend(n.field(b"declaration")),
                }
            }
            while let Some(d) = todo.pop() {
                match d.ty() {
                    b"identifier"
                    | b"type_identifier"
                    | b"shorthand_property_identifier_pattern" => {
                        names.insert(self.text(d).to_owned());
                    }
                    b"ambient_declaration"
                    | b"lexical_declaration"
                    | b"variable_declaration"
                    | b"object_pattern"
                    | b"array_pattern"
                    | b"rest_pattern" => todo.extend(d.children()),
                    b"pair_pattern" => todo.extend(d.field(b"value")),
                    b"assignment_pattern" | b"object_assignment_pattern" => {
                        todo.extend(d.field(b"left"));
                    }
                    _ => todo.extend(d.field(b"name")),
                }
            }
        }
        self.facts.exports = module.then_some(names);
    }

    fn js_children(&mut self, n: Node, at: At) {
        for c in n.children() {
            self.js_visit(c, at);
        }
    }

    // A statement run only under a condition: a write in it is in force in
    // it alone.
    fn js_branch(&mut self, n: Node, at: At) {
        self.js_visit(n, within(n, at));
    }

    fn js_block(&mut self, n: Node, at: At) -> At {
        At {
            scope: self.scope(at.scope, false, false),
            ..within(n, at)
        }
    }

    fn js_visit(&mut self, n: Node, at: At) {
        let mut at = at;
        at.depth += 1;
        if at.depth > DEPTH {
            return;
        }
        match n.ty() {
            b"comment" => {}
            b"statement_block" => {
                // One that stands alone always runs.
                let scope = self.scope(at.scope, false, false);
                self.js_children(n, At { scope, ..at });
            }
            b"switch_body" => {
                let at = self.js_block(n, at);
                self.js_children(n, at);
            }
            // The body may stop halfway, and `break` leaves a labeled one.
            b"try_statement" | b"labeled_statement" => {
                for c in n.children() {
                    if c.ty() == b"finally_clause" {
                        self.js_children(c, at);
                    } else {
                        self.js_branch(c, at);
                    }
                }
            }
            b"class_static_block" => {
                let mut at = self.js_block(n, at);
                at.scope = self.scope(at.scope, true, false);
                self.js_children(n, at);
            }
            b"else_clause" | b"switch_case" | b"switch_default" => {
                self.js_children(n, within(n, at));
            }
            b"if_statement" => {
                if let Some(c) = n.field(b"condition") {
                    self.js_visit(c, at);
                }
                if let Some((test, then)) = n.field(b"condition").zip(n.field(b"consequence")) {
                    self.js_holds(test, at, then, true);
                }
                if let Some((test, other)) = n.field(b"condition").zip(n.field(b"alternative")) {
                    self.js_holds(test, at, other, false);
                }
                for f in [b"consequence".as_slice(), b"alternative"] {
                    if let Some(c) = n.field(f) {
                        self.js_branch(c, at);
                    }
                }
            }
            b"while_statement" | b"do_statement" | b"for_statement" => {
                self.facts.loops.push(n.start()..n.end());
                let at = self.js_block(n, at);
                for c in n.children() {
                    self.js_branch_of_loop(n, c, at);
                }
            }
            b"for_in_statement" => self.js_for(n, at),
            b"catch_clause" => {
                let at = self.js_block(n, at);
                if let Some(p) = n.field(b"parameter") {
                    self.js_pattern(p, at, None, Some(at.scope), n.start());
                }
                if let Some(b) = n.field(b"body") {
                    self.js_visit(b, at);
                }
            }
            b"return_statement" => {
                let value = n.children().into_iter().find(|c| c.ty() != b"comment");
                let value = match value {
                    Some(v) => self.js_expr(v, at),
                    None => self.add(Expr::Nothing),
                };
                if let Some(f) = at.function {
                    self.facts.functions[f].returns.push(value);
                }
            }
            b"function_declaration" | b"generator_function_declaration" | b"function_signature" => {
                let name = n.field(b"name");
                let f = self.js_function(n, name, at, None, Context::None);
                if let Some(name) = name {
                    let name = self.text(name);
                    self.bind(at.scope, name, at.block.0, at.block, Value::Function(f));
                }
            }
            b"class_declaration" | b"abstract_class_declaration" => {
                let class = self.js_class(n, at);
                if let Some(name) = n.field(b"name") {
                    let name = self.text(name);
                    self.bind(at.scope, name, at.block.0, at.block, Value::Class(class));
                    self.js_declare(at.scope, name, TypeDeclaration::Class(class));
                }
            }
            b"interface_declaration" => self.js_interface(n, at),
            b"type_alias_declaration" => {
                let inner = At {
                    scope: self.scope(at.scope, false, false),
                    ..at
                };
                self.js_type_parameters(n, inner);
                let ty = match n.field(b"value") {
                    Some(v) => self.js_type(v, inner),
                    None => self.ty(Type::Unknown),
                };
                if let Some(name) = n.field(b"name") {
                    self.js_declare(at.scope, self.text(name), TypeDeclaration::Alias(ty));
                }
            }
            b"enum_declaration" | b"internal_module" | b"module" => {
                if let Some(name) = n.field(b"name") {
                    let name = self.text(name);
                    let ty = self.ty(Type::Unknown);
                    self.bind(at.scope, name, at.block.0, at.block, Value::Opaque);
                    self.js_declare(at.scope, name, TypeDeclaration::Alias(ty));
                }
                if let Some(body) = n.field(b"body") {
                    let mut at = self.js_block(body, at);
                    at.scope = self.scope(at.scope, true, false);
                    at.this = None;
                    at.this_type = None;
                    self.js_children(body, at);
                }
            }
            b"lexical_declaration" | b"variable_declaration" => {
                let scope = if n.ty() == b"variable_declaration" {
                    self.facts.scopes[at.scope].function
                } else {
                    at.scope
                };
                for d in n.children() {
                    if d.ty() == b"variable_declarator" {
                        self.js_declarator(d, at, scope);
                    }
                }
            }
            b"import_statement" => self.js_import(n, at),
            b"import_alias" => {
                if let Some(name) = n.children().first() {
                    let name = self.text(*name);
                    self.bind(at.scope, name, at.block.0, at.block, Value::Opaque);
                }
            }
            b"program"
            | b"export_statement"
            | b"expression_statement"
            | b"ambient_declaration"
            | b"throw_statement"
            | b"switch_statement"
            | b"with_statement" => {
                self.js_children(n, at);
            }
            _ => {
                self.js_expr(n, at);
            }
        }
    }

    // Where a condition is known to be true, or false, so are the type tests
    // that follow from it.
    fn js_holds(&mut self, condition: Node, at: At, then: Node, holds: bool) {
        let mut stack = vec![(condition, holds)];
        while let Some((c, holds)) = stack.pop() {
            let operator = c.field(b"operator").map_or(b"".as_slice(), Node::ty);
            match (c.ty(), operator, holds) {
                (b"parenthesized_expression", ..) => {
                    stack.extend(c.children().into_iter().map(|c| (c, holds)));
                }
                (b"unary_expression", b"!", _) => {
                    stack.extend(c.field(b"argument").map(|c| (c, !holds)));
                }
                (b"binary_expression", b"&&", true) | (b"binary_expression", b"||", false) => {
                    stack.extend(c.field(b"left").map(|c| (c, holds)));
                    stack.extend(c.field(b"right").map(|c| (c, holds)));
                }
                (b"binary_expression", b"instanceof", true) => {
                    self.holds(c, at, (then.start(), then.end()));
                }
                _ => {}
            }
        }
    }

    // The parts of a loop's header run in the loop's scope, its body only
    // when it iterates.
    fn js_branch_of_loop(&mut self, n: Node, c: Node, at: At) {
        let runs = |field: &[u8]| n.field(field).is_some_and(|b| b.start() == c.start());
        if runs(b"body") || runs(b"increment") {
            self.js_branch(c, at);
        } else {
            self.js_visit(c, at);
        }
    }

    fn js_declare(&mut self, scope: Id, name: &str, declaration: TypeDeclaration) {
        self.facts.scopes[scope]
            .types
            .entry(name.to_owned())
            .or_default()
            .push(declaration);
    }

    fn js_for(&mut self, n: Node, at: At) {
        self.facts.loops.push(n.start()..n.end());
        let right = match n.field(b"right") {
            Some(r) => self.js_expr(r, at),
            None => self.add(Expr::Unknown),
        };
        let inner = self.js_block(n, at);
        let of = n.field(b"operator").is_some_and(|o| o.ty() == b"of");
        let value = if !of {
            self.add(Expr::Text)
        } else if has(n, b"await") {
            self.add(Expr::Unknown)
        } else {
            self.add(Expr::Each(right))
        };
        let from = n.field(b"body").map_or(n.end(), Node::start);
        if let Some(left) = n.field(b"left") {
            let scope = match n.field(b"kind").map(Node::ty) {
                Some(b"var") => Some(self.facts.scopes[at.scope].function),
                Some(_) => Some(inner.scope),
                None => None,
            };
            self.js_pattern(left, inner, Some(value), scope, from);
        }
        if let Some(body) = n.field(b"body") {
            self.js_visit(body, inner);
        }
    }

    fn js_declarator(&mut self, d: Node, at: At, scope: Id) {
        let ty = d
            .field(b"type")
            .or_else(|| {
                d.children()
                    .into_iter()
                    .find(|c| c.ty() == b"type_annotation")
            })
            .map(|t| self.js_type(t, at));
        let context = ty.map_or(Context::None, Context::Declared);
        let value = d.field(b"value").map(|v| self.js_value(v, at, context));
        let Some(name) = d.field(b"name") else { return };
        if name.ty() == b"identifier" {
            self.js_named(value, name);
            let value = match (ty, value) {
                // What a call of it runs is known whatever type it is given.
                (Some(_), Some(v)) if matches!(self.facts.exprs[v], Expr::Function(_)) => {
                    Value::Init(v)
                }
                (Some(ty), _) => Value::Typed(ty),
                (None, Some(v)) => Value::Init(v),
                (None, None) => Value::Init(self.add(Expr::Nothing)),
            };
            let name = self.text(name);
            self.bind(scope, name, d.end(), at.block, value);
        } else {
            let value = match (ty, value) {
                (Some(ty), _) => Some(self.add(Expr::Typed(ty))),
                (None, value) => value,
            };
            self.js_pattern(name, at, value, Some(scope), d.end());
        }
    }

    // A function or class without a name of its own is declared under the one
    // it is first given.
    fn js_named(&mut self, value: Option<Id>, name: Node) {
        let text = self.text(name);
        let (named, at) = match value.map(|v| &self.facts.exprs[v]) {
            Some(&Expr::Function(f)) => {
                let f = &mut self.facts.functions[f];
                (&mut f.name, &mut f.name_at)
            }
            Some(&Expr::Class(c)) => {
                let c = &mut self.facts.classes[c];
                (&mut c.name, &mut c.name_at)
            }
            _ => return,
        };
        if named.is_empty() {
            *named = text.to_owned();
            *at = name.start();
        }
    }

    // Bind what a pattern names to its part of `value`: in `scope` for a
    // declaration, by assignment without one.
    fn js_pattern(&mut self, n: Node, at: At, value: Option<Id>, scope: Option<Id>, from: usize) {
        let mut at = at;
        at.depth += 1;
        if at.depth > DEPTH {
            return;
        }
        match n.ty() {
            b"identifier" | b"shorthand_property_identifier_pattern" => {
                let name = self.text(n);
                let value = value.map_or(Value::Opaque, Value::Init);
                match scope {
                    Some(scope) => self.bind(scope, name, from, at.block, value),
                    None => self.write(at.scope, name, from, at.block, value),
                }
            }
            b"object_pattern" => {
                for c in n.children() {
                    match c.ty() {
                        b"shorthand_property_identifier_pattern" => {
                            let part = value.map(|v| self.js_part(v, c));
                            self.js_pattern(c, at, part, scope, from);
                        }
                        b"object_assignment_pattern" => {
                            let Some(left) = c.field(b"left") else {
                                continue;
                            };
                            let part = value.map(|v| self.js_part(v, left));
                            let part = self.js_default(c, at, part);
                            self.js_pattern(left, at, part, scope, from);
                        }
                        b"pair_pattern" => {
                            let key = c.field(b"key");
                            let part = match key.map(Node::ty) {
                                Some(b"property_identifier") => {
                                    value.zip(key).map(|(v, k)| self.js_part(v, k))
                                }
                                Some(_) => {
                                    if let Some(k) = key {
                                        self.js_children(k, at);
                                    }
                                    None
                                }
                                None => None,
                            };
                            if let Some(v) = c.field(b"value") {
                                self.js_pattern(v, at, part, scope, from);
                            }
                        }
                        _ => self.js_pattern(c, at, None, scope, from),
                    }
                }
            }
            b"array_pattern" => {
                let mut position = 0;
                for c in n.all_children() {
                    match c.ty() {
                        b"," => position += 1,
                        b"[" | b"]" | b"comment" => {}
                        b"rest_pattern" => {
                            let part = value.map(|v| self.add(Expr::Slice(v)));
                            self.js_pattern(c, at, part, scope, from);
                        }
                        _ => {
                            let part = value.map(|v| self.add(Expr::Item(v, position)));
                            self.js_pattern(c, at, part, scope, from);
                        }
                    }
                }
            }
            b"assignment_pattern" => {
                let part = self.js_default(n, at, value);
                if let Some(left) = n.field(b"left") {
                    self.js_pattern(left, at, part, scope, from);
                }
            }
            b"rest_pattern" => {
                for c in n.children() {
                    self.js_pattern(c, at, value, scope, from);
                }
            }
            b"member_expression" => self.js_target(n, at, value),
            b"subscript_expression" => {
                let written = self.js_expr(n, at);
                match &self.facts.exprs[written] {
                    Expr::Member(object, name) => {
                        let (object, name) = (*object, name.clone());
                        self.rewrite(name, Some(object));
                    }
                    Expr::Index(object, _) => {
                        let object = *object;
                        self.grown.push((object, value));
                        self.rekeyed.push((object, value));
                        self.js_uncast(n, at, value);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // `(Sub.prototype as any)[key] = value` is a write to `Sub.prototype`.
    fn js_uncast(&mut self, n: Node, at: At, value: Option<Id>) {
        let object = n.field(b"object");
        let mut inner = object;
        while let Some(c) = inner.filter(|c| {
            matches!(
                c.ty(),
                b"parenthesized_expression"
                    | b"as_expression"
                    | b"satisfies_expression"
                    | b"non_null_expression"
            )
        }) {
            inner = c.children().into_iter().find(|c| c.ty() != b"comment");
        }
        let Some(inner) = inner.filter(|c| object.is_some_and(|o| o.ty() != c.ty())) else {
            return;
        };
        let named = |c: Node| c.ty() == b"identifier";
        if named(inner) || inner.field(b"object").is_some_and(named) {
            let object = self.js_expr(inner, at);
            self.rekeyed.push((object, value));
        }
    }

    fn js_part(&mut self, value: Id, key: Node) -> Id {
        let name = self.text(key).to_owned();
        self.add(Expr::Member(value, name))
    }

    fn js_default(&mut self, n: Node, at: At, value: Option<Id>) -> Option<Id> {
        let right = n.field(b"right")?;
        let default = self.js_expr(right, within(right, at));
        value.map(|v| self.add(Expr::OneOf(vec![v, default])))
    }

    // `this.name = value`, or a member of anything else, whose object is
    // read and whose name is then written from outside its class.
    fn js_target(&mut self, n: Node, at: At, value: Option<Id>) {
        let (Some(object), Some(property)) = (n.field(b"object"), n.field(b"property")) else {
            return;
        };
        let name = self.text(property);
        match at.this.filter(|_| object.ty() == b"this") {
            // `this.name = this.name.bind(this)` keeps the method.
            Some(_) if value.is_some_and(|v| self.js_rebinds(v, name)) => {}
            Some((class, is_static)) => {
                let value = value.map_or(Value::Opaque, Value::Init);
                self.member(class, name, is_static, value);
            }
            None => {
                let object = self.js_expr(object, at);
                self.rewrite(name.to_owned(), Some(object));
            }
        }
    }

    // Whether `value` is `this.name.bind(...)`.
    fn js_rebinds(&self, value: Id, name: &str) -> bool {
        let exprs = &self.facts.exprs;
        let Expr::Call { callee, .. } = &exprs[value] else {
            return false;
        };
        let Expr::Member(method, bind) = &exprs[*callee] else {
            return false;
        };
        let Expr::Member(this, member) = &exprs[*method] else {
            return false;
        };
        &**bind == "bind" && &**member == name && matches!(exprs[*this], Expr::This(_))
    }

    fn js_import(&mut self, n: Node, at: At) {
        let Some(module) = n
            .field(b"source")
            .map(|s| self.text(s).trim_matches(['"', '\'', '`']).to_owned())
        else {
            // `import x = require("m")`.
            for c in n.children() {
                if let Some(name) = c.children().first().filter(|c| c.ty() == b"identifier") {
                    let name = self.text(*name);
                    self.bind(at.scope, name, 0, at.block, Value::Opaque);
                }
            }
            return;
        };
        let mut names = Vec::new();
        for clause in n.children() {
            if clause.ty() != b"import_clause" {
                continue;
            }
            for c in clause.children() {
                match c.ty() {
                    b"identifier" => names.push((c, Some("default"))),
                    b"namespace_import" => {
                        if let Some(name) = c.children().first() {
                            names.push((*name, None));
                        }
                    }
                    b"named_imports" => {
                        for spec in c.children() {
                            let Some(name) = spec.field(b"name") else {
                                continue;
                            };
                            let member = self.text(name).trim_matches(['"', '\'']);
                            names.push((spec.field(b"alias").unwrap_or(name), Some(member)));
                        }
                    }
                    _ => {}
                }
            }
        }
        for (name, member) in names {
            let value = Value::Import {
                module: module.clone(),
                member: member.map(str::to_owned),
            };
            let name = self.text(name);
            self.bind(at.scope, name, 0, at.block, value);
        }
    }

    fn js_type_parameters(&mut self, n: Node, at: At) {
        let Some(list) = n.field(b"type_parameters") else {
            return;
        };
        for p in list.children() {
            let bound = p
                .field(b"constraint")
                .and_then(|c| c.children().into_iter().next())
                .map(|c| self.js_type(c, at));
            if let Some(name) = p.field(b"name") {
                let name = self.text(name);
                self.js_declare(at.scope, name, TypeDeclaration::Parameter(bound));
            }
        }
    }

    /// Read a function; `class` is the class it is a member of, with
    /// whether it is static.
    fn js_function(
        &mut self,
        n: Node,
        name: Option<Node>,
        at: At,
        class: Option<(Id, bool)>,
        context: Context,
    ) -> Id {
        let scope = self.scope(at.scope, true, false);
        let id = self.facts.functions.len();
        self.facts.functions.push(Function {
            name: name.map(|n| self.text(n).to_owned()).unwrap_or_default(),
            name_at: name.map_or(n.start(), Node::start),
            class: class.map(|c| c.0),
            is_async: has(n, b"async"),
            generator: n.ty_str().starts_with("generator") || has(n, b"*"),
            property: has(n, b"get") || has(n, b"static get"),
            bodyless: n.field(b"body").is_none(),
            ..Function::default()
        });
        let range = (n.start(), n.end());
        let mut inner = At {
            scope,
            this: match n.ty() {
                b"arrow_function" => at.this,
                _ => class,
            },
            this_type: at.this_type.filter(|_| n.ty() == b"arrow_function"),
            function: Some(id),
            block: range,
            body: range,
            entered_async: false,
            depth: at.depth + 1,
        };
        self.js_type_parameters(n, inner);
        if n.ty() == b"function_expression" || n.ty() == b"function" {
            if let Some(name) = n.field(b"name") {
                // The name a function expression gives itself.
                let outer = self.scope(at.scope, false, false);
                self.facts.scopes[scope].parent = Some(outer);
                let name = self.text(name);
                self.bind(outer, name, range.0, range, Value::Function(id));
            }
        }
        let mut params = Vec::new();
        if let Some(p) = n.field(b"parameter") {
            let value = self.js_context(context, 0);
            self.js_pattern(p, inner, value, Some(scope), range.0);
            params.push(None);
        }
        for p in n
            .field(b"parameters")
            .map(Node::children)
            .unwrap_or_default()
        {
            if p.ty() == b"comment" || p.ty() == b"decorator" {
                continue;
            }
            let (pattern, ty, default) = match p.ty() {
                b"required_parameter" | b"optional_parameter" => {
                    (p.field(b"pattern"), p.field(b"type"), p.field(b"value"))
                }
                b"assignment_pattern" => (p.field(b"left"), None, p.field(b"right")),
                _ => (Some(p), None, None),
            };
            let Some(pattern) = pattern else { continue };
            let ty = ty.map(|t| {
                let ty = self.js_type(t, inner);
                // An argument of type `this` is an instance of the class.
                match inner.this {
                    Some((class, false)) if matches!(self.facts.types[ty], Type::This) => {
                        let this = self.add(Expr::This(class));
                        self.ty(Type::Value(this))
                    }
                    _ => ty,
                }
            });
            if pattern.ty() == b"this" {
                inner.this = None;
                inner.this_type = ty;
                continue;
            }
            for c in p.children() {
                if c.ty() == b"decorator" {
                    self.js_visit(c, at);
                }
            }
            let default = default.map(|d| self.js_expr(d, inner));
            let name = self.text(pattern);
            if let (b"identifier", Some(ty)) = (pattern.ty(), ty) {
                self.bind(scope, name, range.0, range, Value::Typed(ty));
            } else {
                let value = match ty {
                    Some(ty) => Some(self.add(Expr::Typed(ty))),
                    None if pattern.ty() == b"rest_pattern" => None,
                    None => self
                        .js_context(context, params.len())
                        .or(default.filter(|_| self.typed)),
                };
                self.js_pattern(pattern, inner, value, Some(scope), range.0);
            }
            // `constructor(private x: X)` declares the field too.
            if let Some((class, false)) = class {
                if p.children()
                    .iter()
                    .any(|c| c.ty() == b"accessibility_modifier")
                    || has(p, b"readonly")
                {
                    self.member(class, name, false, ty.map_or(Value::Opaque, Value::Typed));
                }
            }
            params.push(ty);
        }
        let result = n.field(b"return_type").map(|t| self.js_type(t, inner));
        self.facts.functions[id].params = params;
        self.facts.functions[id].result = result;
        if let Some(body) = n.field(b"body") {
            if body.ty() == b"statement_block" {
                let ends = |c: &Node| c.ty() == b"return_statement";
                self.facts.functions[id].always_returns = body.children().iter().any(ends);
                self.js_visit(body, inner);
            } else {
                let value = self.js_expr(body, inner);
                self.facts.functions[id].returns.push(value);
            }
        }
        id
    }

    fn js_context(&mut self, context: Context, param: usize) -> Option<Id> {
        match context {
            Context::None => None,
            Context::Argument { callee, first, arg } => Some(self.add(Expr::Argument {
                callee,
                first,
                arg,
                param,
            })),
            Context::Declared(ty) => Some(self.add(Expr::Declared { ty, param })),
        }
    }

    fn js_class(&mut self, n: Node, at: At) -> Id {
        let name = n.field(b"name");
        let class = self.class(
            name.map(|n| self.text(n)).unwrap_or_default(),
            name.map_or(n.start(), Node::start),
            ClassKind::Class,
        );
        let at = At {
            scope: self.scope(at.scope, false, false),
            ..at
        };
        self.class_scopes.insert(at.scope, class);
        self.js_type_parameters(n, at);
        if let Some(name) = name.filter(|_| n.ty() == b"class") {
            let name = self.text(name);
            self.bind(
                at.scope,
                name,
                n.start(),
                (n.start(), n.end()),
                Value::Class(class),
            );
        }
        for c in n.children() {
            match c.ty() {
                b"class_heritage" => {
                    for h in c.children() {
                        let value = match h.ty() {
                            b"implements_clause" => continue,
                            b"extends_clause" => h.field(b"value"),
                            _ => Some(h),
                        };
                        if let Some(v) = value {
                            let base = self.js_expr(v, at);
                            self.facts.classes[class].bases.push(Base::Value(base));
                        }
                    }
                }
                b"decorator" => self.js_visit(c, at),
                _ => {}
            }
        }
        for m in n.field(b"body").map(Node::children).unwrap_or_default() {
            self.js_member(m, at, class);
        }
        class
    }

    fn js_member(&mut self, m: Node, at: At, class: Id) {
        let is_static = has(m, b"static") || has(m, b"static get");
        let inside = At {
            this: Some((class, is_static)),
            this_type: None,
            function: None,
            depth: at.depth + 1,
            ..within(m, at)
        };
        match m.ty() {
            b"method_definition" | b"method_signature" | b"abstract_method_signature" => {
                let name = m.field(b"name");
                let f = self.js_function(m, name, inside, Some((class, is_static)), Context::None);
                if let Some(name) = name {
                    self.js_computed_member(name, at, class, is_static, Origin::Body);
                    if let Some(name) = member_name(name, self.src) {
                        // A setter alone hides an inherited member too.
                        let value = if has(m, b"set") {
                            Value::Opaque
                        } else {
                            Value::Function(f)
                        };
                        self.member(class, name, is_static, value);
                    }
                }
            }
            b"public_field_definition" | b"field_definition" | b"property_signature" => {
                let outer = at;
                let at = At {
                    scope: self.scope(at.scope, true, false),
                    ..inside
                };
                let name = m.field(b"name").or_else(|| m.field(b"property"));
                let origin = if m.ty() == b"property_signature" {
                    Origin::Body
                } else {
                    Origin::Field
                };
                let ty = m.field(b"type").map(|t| self.js_type(t, at));
                let context = ty.map_or(Context::None, Context::Declared);
                let value = m.field(b"value").map(|v| self.js_value(v, at, context));
                if let Some(name) = name {
                    self.js_named(value, name);
                }
                let value = match (ty, value) {
                    (Some(_), Some(v)) if matches!(self.facts.exprs[v], Expr::Function(_)) => {
                        Value::Init(v)
                    }
                    (Some(ty), _) => Value::Typed(ty),
                    (None, Some(v)) => Value::Init(v),
                    (None, None) => Value::Init(self.add(Expr::Nothing)),
                };
                if let Some(name) = name {
                    self.js_computed_member(name, outer, class, is_static, origin);
                }
                if let Some(name) = name.and_then(|n| member_name(n, self.src)) {
                    self.member_from(origin, class, name, is_static, value);
                }
                for d in m.children() {
                    if d.ty() == b"decorator" {
                        self.js_visit(d, at);
                    }
                }
            }
            b"class_static_block" => {
                let at = At {
                    this: Some((class, true)),
                    ..inside
                };
                self.js_visit(m, at);
            }
            b"decorator" => self.js_visit(m, at),
            _ => {}
        }
    }

    // A member under a computed name can be any that the class or a base
    // declares, unless the name is a symbol.
    fn js_computed_member(
        &mut self,
        name: Node,
        at: At,
        class: Id,
        is_static: bool,
        origin: Origin,
    ) {
        if name.ty() != b"computed_property_name" {
            return;
        }
        let key = name.children().into_iter().find(|c| c.ty() != b"comment");
        let Some(key) = key else { return };
        let value = self.js_expr(key, at);
        if self.js_computed(name) && key.ty() != b"string" {
            self.facts.classes[class].computed.push(Computed {
                is_static,
                origin,
                key: Some(value),
                value: None,
            });
        }
    }

    fn js_interface(&mut self, n: Node, at: At) {
        let Some(name) = n.field(b"name") else { return };
        let class = self.class(self.text(name), name.start(), ClassKind::Interface);
        self.js_declare(at.scope, self.text(name), TypeDeclaration::Class(class));
        let at = At {
            scope: self.scope(at.scope, false, false),
            ..at
        };
        self.js_type_parameters(n, at);
        for c in n.children() {
            if c.ty() == b"extends_type_clause" || c.ty() == b"extends_clause" {
                for t in c.children() {
                    let base = self.js_type(t, at);
                    self.facts.classes[class].bases.push(Base::Type(base));
                }
            }
        }
        for m in n.field(b"body").map(Node::children).unwrap_or_default() {
            self.js_member(m, at, class);
        }
    }

    // An expression, whose own parameters `context` types when it is a
    // function.
    fn js_value(&mut self, n: Node, at: At, context: Context) -> Id {
        if is_function(n) && at.depth < DEPTH {
            let f = self.js_function(n, n.field(b"name"), at, None, context);
            return self.add(Expr::Function(f));
        }
        self.js_expr(n, at)
    }

    fn js_expr(&mut self, n: Node, at: At) -> Id {
        let mut at = at;
        at.depth += 1;
        if at.depth > DEPTH {
            return self.add(Expr::Unknown);
        }
        let expr = match n.ty() {
            b"identifier" | b"shorthand_property_identifier" => match self.text(n) {
                "undefined" => Expr::Nothing,
                name => Expr::Name {
                    name: name.to_owned(),
                    scope: at.scope,
                    at: n.start(),
                },
            },
            b"this" => match at.this {
                Some((class, true)) => Expr::ThisClass(class),
                Some((class, false)) => Expr::This(class),
                None => at.this_type.map_or(Expr::Unknown, Expr::Typed),
            },
            b"super" => match at.this {
                Some((class, is_static)) => Expr::Super { class, is_static },
                None => Expr::Unknown,
            },
            b"null" | b"undefined" => Expr::Nothing,
            b"string" => {
                let quoted = self.text(n);
                let word = quoted
                    .get(1..quoted.len().saturating_sub(1))
                    .unwrap_or_default();
                let named = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$');
                if !word.is_empty() && word.len() <= WORD && word.bytes().all(named) {
                    Expr::Word(word.into())
                } else {
                    Expr::Text
                }
            }
            b"number" | b"true" | b"false" => Expr::Plain,
            b"template_string" => {
                self.js_children(n, at);
                Expr::Text
            }
            b"parenthesized_expression"
            | b"non_null_expression"
            | b"satisfies_expression"
            | b"instantiation_expression" => {
                let inner = n.children().into_iter().find(|c| c.ty() != b"comment");
                return match inner {
                    Some(c) => self.js_expr(c, at),
                    None => self.add(Expr::Unknown),
                };
            }
            b"as_expression" => {
                let parts = n.children();
                let Some(value) = parts.first() else {
                    return self.add(Expr::Unknown);
                };
                let value = self.js_expr(*value, at);
                match parts.get(1) {
                    Some(t) => Expr::Typed(self.js_type(*t, at)),
                    None => return value,
                }
            }
            b"type_assertion" => {
                let parts = n.children();
                let ty = parts
                    .first()
                    .and_then(|t| t.children().into_iter().next())
                    .map(|t| self.js_type(t, at));
                if let Some(value) = parts.get(1) {
                    self.js_expr(*value, at);
                }
                ty.map_or(Expr::Unknown, Expr::Typed)
            }
            b"sequence_expression" => {
                let mut last = None;
                for c in n.children() {
                    last = Some(self.js_expr(c, at));
                }
                return last.unwrap_or_else(|| self.add(Expr::Unknown));
            }
            b"ternary_expression" => {
                if let Some(c) = n.field(b"condition") {
                    self.js_expr(c, at);
                }
                if let Some((test, then)) = n.field(b"condition").zip(n.field(b"consequence")) {
                    self.js_holds(test, at, then, true);
                }
                if let Some((test, other)) = n.field(b"condition").zip(n.field(b"alternative")) {
                    self.js_holds(test, at, other, false);
                }
                let mut either = Vec::new();
                for f in [b"consequence".as_slice(), b"alternative"] {
                    if let Some(c) = n.field(f) {
                        either.push(self.js_expr(c, within(c, at)));
                    }
                }
                Expr::OneOf(either)
            }
            b"binary_expression" => self.js_binary(n, at),
            b"unary_expression" => {
                self.js_children(n, at);
                match n.field(b"operator").map(Node::ty) {
                    Some(b"void") => Expr::Nothing,
                    Some(b"typeof") => Expr::Text,
                    _ => Expr::Plain,
                }
            }
            b"update_expression" => {
                self.js_children(n, at);
                Expr::Plain
            }
            b"assignment_expression" => {
                let ident = |s: &Self, l: Node| (l.ty() == b"identifier").then(|| s.text(l));
                let left = n.field(b"left");
                let value = match n.field(b"right") {
                    Some(r) => self.js_expr(r, at),
                    None => self.add(Expr::Unknown),
                };
                if let Some(left) = left {
                    match ident(self, left) {
                        Some(name) => {
                            self.write(at.scope, name, n.end(), at.block, Value::Init(value));
                        }
                        None => self.js_pattern(left, at, Some(value), None, n.end()),
                    }
                }
                return value;
            }
            b"augmented_assignment_expression" => {
                let value = match n.field(b"right") {
                    Some(r) => self.js_expr(r, within(r, at)),
                    None => self.add(Expr::Unknown),
                };
                let fills = n
                    .field(b"operator")
                    .is_some_and(|o| matches!(o.ty(), b"||=" | b"??="));
                let left = n.field(b"left");
                let result = match left.filter(|l| fills && l.ty() == b"identifier") {
                    Some(l) => {
                        let old = self.js_expr(l, at);
                        self.add(Expr::OneOf(vec![old, value]))
                    }
                    None => value,
                };
                if let Some(left) = left {
                    let value = Some(result).filter(|_| fills);
                    self.js_pattern(left, at, value, None, n.end());
                }
                return if fills {
                    result
                } else {
                    self.add(Expr::Unknown)
                };
            }
            b"await_expression" => match n.children().first() {
                Some(c) => Expr::Await(self.js_expr(*c, at)),
                None => Expr::Unknown,
            },
            b"array" => {
                let mut items = Vec::new();
                for c in n.children() {
                    if c.ty() == b"spread_element" {
                        for v in c.children() {
                            let v = self.js_expr(v, at);
                            items.push(self.add(Expr::Each(v)));
                        }
                    } else if c.ty() != b"comment" {
                        items.push(self.js_expr(c, at));
                    }
                }
                Expr::List(items)
            }
            b"object" => Expr::This(self.js_object(n, at)),
            b"arrow_function" | b"function_expression" | b"function" | b"generator_function" => {
                return self.js_value(n, at, Context::None);
            }
            b"class" => Expr::Class(self.js_class(n, at)),
            b"member_expression" => {
                let Some((object, property)) = n.field(b"object").zip(n.field(b"property")) else {
                    return self.add(Expr::Unknown);
                };
                let object = self.js_expr(object, at);
                let read = self.add(Expr::Member(object, self.text(property).to_owned()));
                if property.ty() == b"private_property_identifier" {
                    self.privates.push((read, at.scope));
                }
                return read;
            }
            b"subscript_expression" => {
                let Some((object, index)) = n.field(b"object").zip(n.field(b"index")) else {
                    return self.add(Expr::Unknown);
                };
                let object = self.js_expr(object, at);
                self.js_expr(index, at);
                match index.ty() {
                    b"number" => Expr::Index(object, self.text(index).parse().ok()),
                    b"string" => {
                        let name = self.text(index).trim_matches(['"', '\'']);
                        Expr::Member(object, name.to_owned())
                    }
                    _ => Expr::Index(object, None),
                }
            }
            b"call_expression" => return self.js_call(n, at),
            b"new_expression" => {
                let Some(constructor) = n.field(b"constructor") else {
                    return self.add(Expr::Unknown);
                };
                let callee = self.js_expr(constructor, at);
                if let Some(name) = js_callee_name(constructor) {
                    self.call(name, callee, true);
                }
                self.js_arguments(n, at, callee);
                let type_args = n
                    .field(b"type_arguments")
                    .map(Node::children)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|t| self.js_type(t, at))
                    .collect();
                Expr::New { callee, type_args }
            }
            _ => {
                self.js_children(n, at);
                Expr::Unknown
            }
        };
        self.add(expr)
    }

    fn js_binary(&mut self, n: Node, at: At) -> Expr {
        let Some((left, right)) = n.field(b"left").zip(n.field(b"right")) else {
            self.js_children(n, at);
            return Expr::Unknown;
        };
        let operator = n.field(b"operator").map_or(b"".as_slice(), Node::ty);
        let l = self.js_expr(left, at);
        match operator {
            b"||" | b"??" | b"&&" => {
                let r = self.js_expr(right, within(right, at));
                let l = if operator == b"&&" {
                    self.js_holds(left, at, right, true);
                    self.add(Expr::Nothing)
                } else {
                    l
                };
                return Expr::OneOf(vec![l, r]);
            }
            _ => {}
        }
        let r = self.js_expr(right, at);
        if operator == b"instanceof" {
            let name = match left.ty() {
                b"identifier" => Some(left),
                b"member_expression" => left.field(b"property"),
                _ => None,
            };
            if let Some(name) = name {
                let variable = (left.ty() == b"identifier").then_some(n);
                self.narrow(self.text(name), variable, at, r);
            }
        }
        let text = |s: &Self, id: Id| matches!(s.facts.exprs[id], Expr::Text | Expr::Word(_));
        if operator == b"+" && (text(self, l) || text(self, r)) {
            return Expr::Text;
        }
        Expr::Plain
    }

    fn js_object(&mut self, n: Node, at: At) -> Id {
        let class = self.class("", n.start(), ClassKind::Object);
        // What an object literal holds under names it does not say replaces
        // the members before it.
        let unnamed = |m: &Node| match m.ty() {
            b"spread_element" => true,
            b"pair" => m.field(b"key").is_some_and(|k| self.js_computed(k)),
            b"method_definition" => m.field(b"name").is_some_and(|k| self.js_computed(k)),
            _ => false,
        };
        let last = n.children().iter().rposition(unnamed);
        for (i, m) in n.children().into_iter().enumerate() {
            match m.ty() {
                b"pair" => {
                    let Some((key, value)) = m.field(b"key").zip(m.field(b"value")) else {
                        continue;
                    };
                    let value = self.js_expr(value, at);
                    if key.ty() == b"computed_property_name" {
                        self.js_children(key, at);
                    } else {
                        self.js_named(Some(value), key);
                        let name = self.text(key).trim_matches(['"', '\'']);
                        self.member(class, name, false, Value::Init(value));
                    }
                }
                b"shorthand_property_identifier" => {
                    let value = self.js_expr(m, at);
                    self.member(class, self.text(m), false, Value::Init(value));
                }
                b"method_definition" => self.js_member(m, at, class),
                b"spread_element" => self.js_children(m, at),
                _ => {}
            }
            if last == Some(i) {
                let unknown = self.add(Expr::Unknown);
                let class = &mut self.facts.classes[class];
                class.bases.push(Base::Value(unknown));
                class.replace_members();
            }
        }
        class
    }

    // A computed key can be any name, except that of a symbol.
    fn js_computed(&self, key: Node) -> bool {
        let name = self.text(key);
        key.ty() == b"computed_property_name"
            && !name.starts_with("[Symbol.")
            && !matches!(name, "[util.inspect.custom]" | "[inspect.custom]")
    }

    fn js_call(&mut self, n: Node, at: At) -> Id {
        let Some(function) = n.field(b"function") else {
            self.js_children(n, at);
            return self.add(Expr::Unknown);
        };
        let callee = self.js_expr(function, at);
        if let Some(name) = js_callee_name(function) {
            self.call(name, callee, false);
        }
        let args = self.js_arguments(n, at, callee);
        if let Expr::Member(object, name) = &self.facts.exprs[callee] {
            let object = *object;
            if GROWS.contains(&name.as_str()) {
                let nodes = n
                    .field(b"arguments")
                    .map(Node::children)
                    .unwrap_or_default();
                let spread = nodes.iter().any(|a| a.ty() == b"spread_element");
                let nodes = nodes.iter().filter(|a| a.ty() != b"comment").count();
                let added = match name.as_str() {
                    // A spread adds values of its own.
                    _ if nodes != args.len() || spread => None,
                    "push" | "unshift" | "add" => Some(&args[..]),
                    "fill" => args.get(..1),
                    "set" => args.get(1..2),
                    _ => None,
                };
                match added {
                    Some(added) => self.grown.extend(added.iter().map(|&v| (object, Some(v)))),
                    None => self.grown.push((object, None)),
                }
            }
            let object =
                matches!(&self.facts.exprs[object], Expr::Name { name, .. } if name == "Object");
            if object
                && matches!(
                    name.as_str(),
                    "assign" | "defineProperty" | "defineProperties"
                )
            {
                // The descriptor's own keys are no members of the object.
                let one = name == "defineProperty";
                let keys = n.field(b"arguments").map(Node::children);
                self.js_defines(&args, &keys.unwrap_or_default(), one);
            }
        }
        self.add(Expr::Call { callee, args })
    }

    // `Object.assign` and `Object.defineProperty` write members of their
    // first argument.
    fn js_defines(&mut self, args: &[Id], nodes: &[Node], one: bool) {
        let Some((&target, sources)) = args.split_first() else {
            return;
        };
        let mut known =
            args.len() == nodes.len() && !nodes.iter().any(|a| a.ty() == b"spread_element");
        let read = if one { 1 } else { sources.len() };
        for (&source, node) in sources.iter().zip(nodes.iter().skip(1)).take(read) {
            match self.facts.exprs[source] {
                Expr::This(class) if self.facts.classes[class].kind == ClassKind::Object => {
                    let class = &self.facts.classes[class];
                    known &= class.bases.is_empty();
                    let names: Vec<String> = class.members.keys().cloned().collect();
                    for name in names {
                        self.rewrite(name, Some(target));
                    }
                }
                Expr::Text | Expr::Word(_) if node.ty() == b"string" => {
                    let name = self.text(*node).trim_matches(['"', '\'']).to_owned();
                    self.rewrite(name, Some(target));
                }
                _ => known = false,
            }
        }
        if !known {
            self.rekeyed.push((target, None));
        }
    }

    fn js_arguments(&mut self, n: Node, at: At, callee: Id) -> Vec<Id> {
        let Some(list) = n.field(b"arguments") else {
            return Vec::new();
        };
        if list.ty() == b"template_string" {
            self.js_children(list, at);
            return Vec::new();
        }
        // `a?.b(c)` may not reach its arguments.
        let mut at = at;
        let mut next = n.field(b"function");
        let mut called = n;
        loop {
            if has(called, b"optional_chain") || has(called, b"?.") {
                at = within(list, at);
                break;
            }
            let Some(inner) = next else { break };
            called = inner;
            next = inner.field(b"object").or_else(|| inner.field(b"function"));
        }
        let mut args = Vec::new();
        let mut spread = false;
        for a in list.children() {
            if a.ty() == b"comment" {
                continue;
            }
            if a.ty() == b"spread_element" {
                self.js_children(a, at);
                // It stands for any number of arguments.
                if !spread {
                    args.push(self.add(Expr::Unknown));
                }
                spread = true;
                continue;
            }
            let context = if spread {
                Context::None
            } else {
                Context::Argument {
                    callee,
                    first: args.first().copied(),
                    arg: args.len(),
                }
            };
            let value = self.js_value(a, at, context);
            if !spread {
                args.push(value);
            }
        }
        args
    }

    fn js_type(&mut self, n: Node, at: At) -> Id {
        let mut at = at;
        at.depth += 1;
        if at.depth > DEPTH {
            return self.ty(Type::Unknown);
        }
        let only = n.children().into_iter().find(|c| c.ty() != b"comment");
        let named = |s: &Self, name: Node, args: Vec<Id>| Type::Named {
            path: s.text(name).to_owned(),
            args,
            scope: at.scope,
        };
        let ty = match n.ty() {
            b"type_annotation" | b"parenthesized_type" | b"readonly_type" | b"optional_type" => {
                return match only {
                    Some(c) => self.js_type(c, at),
                    None => self.ty(Type::Unknown),
                };
            }
            b"predefined_type" => match self.text(n) {
                "string" => Type::Text,
                "number" | "boolean" | "bigint" | "symbol" => Type::Plain,
                "void" | "undefined" | "never" => Type::Nothing,
                _ => Type::Unknown,
            },
            b"literal_type" => match only.map(Node::ty) {
                Some(b"null" | b"undefined") => Type::Nothing,
                Some(b"string") => Type::Text,
                _ => Type::Plain,
            },
            b"undefined" | b"null" | b"asserts" | b"asserts_annotation" => Type::Nothing,
            b"template_literal_type" => Type::Text,
            b"type_predicate" | b"type_predicate_annotation" => Type::Plain,
            b"type_identifier"
            | b"nested_type_identifier"
            | b"identifier"
            | b"member_expression" => named(self, n, Vec::new()),
            b"generic_type" => {
                let args = n
                    .field(b"type_arguments")
                    .map(Node::children)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|c| c.ty() != b"comment")
                    .map(|t| self.js_type(t, at))
                    .collect();
                match n.field(b"name") {
                    Some(name) => named(self, name, args),
                    None => Type::Unknown,
                }
            }
            b"array_type" => match only {
                Some(c) => Type::List(self.js_type(c, at)),
                None => Type::Unknown,
            },
            b"tuple_type" => {
                let mut items = Vec::new();
                for c in n.children() {
                    let c = match c.ty() {
                        b"comment" => continue,
                        b"rest_type" => return self.ty(Type::Unknown),
                        b"required_parameter" | b"optional_parameter" => c.field(b"type"),
                        _ => Some(c),
                    };
                    items.push(match c {
                        Some(c) => self.js_type(c, at),
                        None => self.ty(Type::Unknown),
                    });
                }
                Type::Tuple(items)
            }
            b"union_type" => {
                let mut items = Vec::new();
                for c in n.children() {
                    if c.ty() != b"comment" {
                        items.push(self.js_type(c, at));
                    }
                }
                Type::Union(items)
            }
            b"function_type" => {
                let inner = At {
                    scope: self.scope(at.scope, false, false),
                    ..at
                };
                self.js_type_parameters(n, inner);
                let mut params = Vec::new();
                for p in n
                    .field(b"parameters")
                    .map(Node::children)
                    .unwrap_or_default()
                {
                    if p.ty() == b"comment"
                        || p.field(b"pattern").is_some_and(|p| p.ty() == b"this")
                    {
                        continue;
                    }
                    let rest = p
                        .field(b"pattern")
                        .is_some_and(|p| p.ty() == b"rest_pattern");
                    params.push(match p.field(b"type").filter(|_| !rest) {
                        Some(t) => self.js_type(t, inner),
                        None => self.ty(Type::Unknown),
                    });
                }
                let result = match n.field(b"return_type") {
                    Some(t) => self.js_type(t, inner),
                    None => self.ty(Type::Unknown),
                };
                Type::Function { params, result }
            }
            b"this_type" => Type::This,
            b"object_type" => {
                let class = self.class("", n.start(), ClassKind::Object);
                for m in n.children() {
                    self.js_member(m, at, class);
                }
                Type::Object(class)
            }
            b"type_query" => match only {
                Some(c) => Type::Value(self.js_expr(c, at)),
                None => Type::Unknown,
            },
            _ => Type::Unknown,
        };
        self.ty(ty)
    }
}

// The node that names what a call calls.
fn js_callee_name(function: Node) -> Option<Node> {
    match function.ty() {
        b"identifier" | b"super" => Some(function),
        b"member_expression" => function.field(b"property"),
        b"parenthesized_expression" | b"non_null_expression" | b"instantiation_expression" => {
            js_callee_name(function.children().into_iter().next()?)
        }
        _ => None,
    }
}
