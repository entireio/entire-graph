//! Select among visible Java declarations at one invocation. Parameter
//! identities belong to the declaring file, argument types to the call site.
use super::*;
use java_scopes::Access;

pub(super) struct Resolver<'s, 'a> {
    pub(super) calls: &'s Calls<'a>,
    pub(super) idx: &'s Index<'a>,
    pub(super) from: &'s Symbol,
}

pub(super) struct Selection<'a> {
    pub(super) target: &'a Symbol,
    pub(super) used_factory: bool,
}

impl<'a> Resolver<'_, 'a> {
    fn declaring_package(&self, symbol: &Symbol) -> &str {
        self.calls
            .type_imports
            .namespace(&symbol.file_path, symbol.source_start_byte)
    }

    fn visible(&self, method: &Symbol, receiver: &str, same_package: bool) -> bool {
        let Some(meta) = self.idx.java_method(method) else {
            return false;
        };
        match meta.access {
            Access::Public => true,
            Access::Private => {
                method.container_id == self.from.container_id && receiver == method.container_id
            }
            Access::Protected => {
                self.declaring_package(method) == self.declaring_package(self.from)
                    || self
                        .idx
                        .extends(&self.from.container_id, &method.container_id)
            }
            Access::Package => {
                same_package || self.idx.interfaces.contains(method.container_id.as_str())
            }
        }
    }

    fn identity(&self, origin: &Symbol, ty: &str) -> String {
        let base = ty.trim_end_matches("[]");
        let id = self.calls.java_type(origin, base).unwrap_or(base);
        format!("{id}{}", &ty[base.len()..])
    }

    pub(super) fn same_signature(&self, a: &Symbol, b: &Symbol) -> bool {
        let Some((left, right)) = self.idx.java_method(a).zip(self.idx.java_method(b)) else {
            return false;
        };
        left.types.len() == right.types.len()
            && left.types.iter().zip(&right.types).all(|(x, y)| {
                if a.file_path == b.file_path && x == y {
                    return true;
                }
                self.identity(a, x) == self.identity(b, y)
            })
    }

    // An override hides just one inherited signature. A same-named method
    // of a different arity does not hide an interface default.
    pub(super) fn candidates(&self, receiver: &str, name: &str) -> Vec<&'a Symbol> {
        let java = &self.idx.declared.java;
        let mut methods: Vec<&Symbol> = Vec::new();
        let mut interfaces = Vec::new();
        let mut owner = receiver;
        let mut same_package = true;
        for depth in 0..32 {
            if self.idx.interfaces.contains(owner) {
                interfaces.push((owner, depth));
                break;
            }
            same_package &= java
                .owners
                .get(owner)
                .is_some_and(|o| self.declaring_package(o) == self.declaring_package(self.from));
            for &method in java.named_methods(owner, name) {
                if self.visible(method, receiver, same_package)
                    && !methods
                        .iter()
                        .any(|prev| prev.container_id != owner && self.same_signature(prev, method))
                {
                    methods.push(method);
                }
            }
            for &base in self.idx.supers.get(owner).into_iter().flatten() {
                if self.idx.interfaces.contains(base) {
                    interfaces.push((base, depth + 1));
                }
            }
            let Some(parent) = self.idx.parent.get(owner) else {
                break;
            };
            owner = parent;
        }
        if interfaces.is_empty() {
            return methods;
        }
        let mut seen = HashSet::new();
        let mut inherited = Vec::new();
        while let Some((id, depth)) = interfaces.pop() {
            if depth > 32 || !seen.insert(id) {
                continue;
            }
            for &method in java.named_methods(id, name) {
                if self.visible(method, receiver, true)
                    && (id == receiver
                        || self.idx.java_method(method).is_some_and(|m| !m.is_static))
                    && !methods.iter().any(|m| self.same_signature(m, method))
                {
                    inherited.push(method);
                }
            }
            for &base in self.idx.supers.get(id).into_iter().flatten() {
                interfaces.push((base, depth + 1));
            }
        }
        // Even an abstract redeclaration hides a less specific default.
        for &method in &inherited {
            if !self.idx.interfaces.contains(receiver)
                && !self.idx.java_method(method).is_some_and(|m| m.is_default)
            {
                continue;
            }
            if !inherited.iter().any(|other| {
                other.container_id != method.container_id
                    && self.idx.extends(&other.container_id, &method.container_id)
                    && self.same_signature(other, method)
            }) {
                methods.push(method);
            }
        }
        methods
    }

    fn argument_type(&self, arg: &Argument) -> Option<String> {
        match arg {
            Argument::Unknown => None,
            Argument::Type(ty) => Some(self.identity(self.from, ty)),
            Argument::Field(name) => {
                let field = self.idx.field_declaration(&self.from.container_id, name)?;
                let ty = self
                    .idx
                    .declared
                    .java
                    .facts(field)?
                    .fields
                    .get(&field.source_start_byte)?;
                Some(self.identity(field, ty))
            }
            Argument::Factory(name, arity) => {
                let mut methods = self
                    .candidates(&self.from.container_id, name)
                    .into_iter()
                    .filter_map(|m| Some((m, self.idx.java_method(m)?)))
                    .filter(|(_, d)| !d.spread && d.types.len() == *arity);
                let (factory, meta) = methods.next()?;
                (methods.next().is_none() && !meta.result.is_empty())
                    .then(|| self.identity(factory, &meta.result))
            }
        }
    }

    pub(super) fn select(&self, call: &Call, methods: &[&'a Symbol]) -> Option<Selection<'a>> {
        let count = call.arguments.len();
        let mut choices = Vec::new();
        for &method in methods {
            let d = self.idx.java_method(method)?;
            if d.types.len() == count || d.spread && count + 1 >= d.types.len() {
                choices.push((method, d));
            }
        }
        if let [(target, _)] = choices[..] {
            return Some(Selection {
                target,
                used_factory: false,
            });
        }
        if choices.is_empty() {
            return None;
        }
        let types: Vec<_> = call
            .arguments
            .iter()
            .map(|a| self.argument_type(a))
            .collect();
        let used_factory = call
            .arguments
            .iter()
            .zip(&types)
            .any(|(arg, ty)| matches!(arg, Argument::Factory(..)) && ty.is_some());
        // Test fixed arity (including a varargs array passed as one argument)
        // before expanding a varargs parameter. Unknown positions cannot
        // distinguish two otherwise applicable signatures.
        for expand in [false, true] {
            let mut applicable = Vec::new();
            for &(method, d) in &choices {
                let mut params: Vec<_> = d.types.iter().map(|t| self.identity(method, t)).collect();
                if expand {
                    if !d.spread {
                        continue;
                    }
                    let array = params.pop()?;
                    params.resize(count, array.strip_suffix("[]")?.to_owned());
                }
                if params.len() == count
                    && types
                        .iter()
                        .zip(&params)
                        .all(|(ty, p)| ty.as_deref().is_none_or(|ty| self.assignable(ty, p)))
                {
                    applicable.push((method, params));
                }
            }
            if applicable.is_empty() {
                continue;
            }
            let mut best = applicable.iter().filter(|(method, params)| {
                applicable.iter().all(|(other, alt)| {
                    method.id == other.id
                        || params
                            .iter()
                            .zip(alt)
                            .zip(&types)
                            .all(|((a, b), ty)| a == b || ty.is_some() && self.assignable(a, b))
                })
            });
            let (target, _) = best.next()?;
            return best.next().is_none().then_some(Selection {
                target,
                used_factory,
            });
        }
        None
    }

    fn assignable(&self, actual: &str, formal: &str) -> bool {
        if actual == formal {
            return true;
        }
        match actual {
            "byte" => matches!(formal, "short" | "int" | "long" | "float" | "double"),
            "short" | "char" => matches!(formal, "int" | "long" | "float" | "double"),
            "int" => matches!(formal, "long" | "float" | "double"),
            "long" => matches!(formal, "float" | "double"),
            "float" => formal == "double",
            "boolean" | "double" | "" => false,
            _ => {
                matches!(formal, "Object" | "java.lang.Object") || self.idx.extends(actual, formal)
            }
        }
    }
}
