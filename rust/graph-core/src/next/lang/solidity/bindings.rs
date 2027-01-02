//! Resolve only explicit Solidity visibility paths. A unique short name
//! elsewhere in the repository is not sufficient evidence for a call.
use super::*;
use crate::syntax::solidity::{
    Facts, Import, Kind, Literal, ReceiverAccess, RestrictedVisibility, Site, TypeRef,
};

struct Scope<'a> {
    file_id: &'a str,
    facts: &'a Facts,
    by_offset: HashMap<usize, &'a Symbol>,
    names: ByName<'a>,
    imports: Vec<(&'a Import, &'a str)>,
    external: Vec<(&'a Import, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Local,
    Super,
    Qualified,
    Instance,
}

#[derive(PartialEq, Eq)]
enum ParameterType<'a> {
    Known(&'a str, &'a str),
    External(&'a str, &'a str, &'a str),
}

struct Extension<'a> {
    target: &'a TypeRef,
    library: &'a Symbol,
    owner: Option<&'a Symbol>,
}

#[derive(Default)]
struct Index<'a> {
    scopes: HashMap<&'a str, Scope<'a>>,
    bases: Bases<'a>,
    incomplete: HashSet<&'a str>,
    extensions: HashMap<&'a str, Vec<Extension<'a>>>,
}

// Store single inheritance as one link rather than duplicating the entire
// ancestor vector for every contract in a chain. Multi-base entries already
// contain their full C3 order.
type Bases<'a> = HashMap<&'a str, Vec<&'a Symbol>>;

fn lineage<'a>(orders: &Bases<'a>, mut owner: &'a Symbol) -> Vec<&'a Symbol> {
    let mut result = vec![owner];
    while let Some(bases) = orders.get(owner.id.as_str()) {
        result.extend(bases);
        let [single] = bases.as_slice() else { break };
        owner = single;
    }
    result
}

fn merge_bases<'a>(direct: &[&'a Symbol], orders: &Bases<'a>) -> Option<Vec<&'a Symbol>> {
    if direct.len() == 1 {
        return Some(direct.to_vec());
    }
    // Solidity lists bases from least to most derived. C3 takes the most
    // preferred parent's lineage first, followed by the local precedence list.
    let parents: Vec<_> = direct.iter().rev().copied().collect();
    let mut lines: Vec<_> = parents.iter().map(|base| lineage(orders, base)).collect();
    lines.push(parents);
    let mut remaining: Vec<_> = lines.iter().map(Vec::as_slice).collect();
    let mut merged = Vec::new();
    while !remaining.is_empty() {
        let next = remaining.iter().map(|line| line[0]).find(|head| {
            !remaining
                .iter()
                .any(|line| line[1..].iter().any(|s| s.id == head.id))
        })?;
        merged.push(next);
        remaining.retain_mut(|line| {
            if line[0].id == next.id {
                *line = &line[1..];
            }
            !line.is_empty()
        });
    }
    Some(merged)
}

// Process parents before their children. A cycle or conflicting precedence
// never supplies an inherited target, even for descendants of that cycle.
fn linearize<'a>(bases: Bases<'a>, incomplete: &mut HashSet<&'a str>) -> Bases<'a> {
    let mut waiting = HashMap::<&str, Vec<&str>>::new();
    let mut pending = HashMap::new();
    let mut ready = Vec::new();
    for (&owner, parents) in &bases {
        let mut count = 0;
        for parent in parents {
            if bases.contains_key(parent.id.as_str()) {
                waiting.entry(&parent.id).or_default().push(owner);
                count += 1;
            }
        }
        if count == 0 {
            ready.push(owner);
        }
        pending.insert(owner, count);
    }
    let mut orders = Bases::new();
    while let Some(owner) = ready.pop() {
        // Keep the known ancestors for shadowing, but propagate any
        // missing base before releasing this contract's children.
        if bases[owner]
            .iter()
            .any(|p| incomplete.contains(p.id.as_str()))
        {
            incomplete.insert(owner);
        }
        let Some(merged) = merge_bases(&bases[owner], &orders) else {
            continue;
        };
        orders.insert(owner, merged);
        for child in waiting.remove(owner).unwrap_or_default() {
            let Some(n) = pending.get_mut(child).filter(|n| **n != 0) else {
                continue;
            };
            *n -= 1;
            if *n == 0 {
                ready.push(child);
            }
        }
    }
    orders
}

fn canonical(ty: &str) -> &str {
    match ty {
        "uint" => "uint256",
        "int" => "int256",
        "byte" => "bytes1",
        "fixed" => "fixed128x18",
        "ufixed" => "ufixed128x18",
        _ => ty,
    }
}

fn scalar(ty: &str) -> bool {
    ty == "bool" || re!(r"^u?int[0-9]+$").is_match(ty)
}

fn elementary(ty: &str) -> bool {
    re!(r"^(?:u?int[0-9]+|bytes[0-9]*|string|address(?: payable)?|bool|u?fixed[0-9]+x[0-9]+)$")
        .is_match(ty)
}

// Widening is valid for an extension argument, but not for a using-for
// directive's target or an override signature.
fn can_widen(actual: &str, expected: &str) -> bool {
    if actual == "address payable" && expected == "address" {
        return true;
    }
    let width = |ty: &str, prefix: &str| ty.strip_prefix(prefix)?.parse::<u16>().ok();
    ["uint", "int", "bytes"].into_iter().any(|prefix| {
        width(actual, prefix)
            .zip(width(expected, prefix))
            .is_some_and(|(a, b)| a < b)
    }) || width(actual, "uint")
        .zip(width(expected, "int"))
        .is_some_and(|(a, b)| a < b)
}

fn unique<'a>(mut items: impl Iterator<Item = &'a Symbol>) -> Option<&'a Symbol> {
    let first = items.next()?;
    items.all(|s| s.id == first.id).then_some(first)
}

impl<'a> Scope<'a> {
    fn new(
        f: &'a File,
        facts: &'a Facts,
        files: &HashMap<&str, &'a File>,
        emit: &mut dyn FnMut(Relation),
    ) -> Self {
        let mut names = ByName::new();
        let mut by_offset = HashMap::new();
        for s in &f.symbols {
            names.entry(&s.qualified_name).or_default().push(s);
            by_offset.insert(s.source_start_byte, s);
        }
        let mut imports = Vec::new();
        let mut external = Vec::new();
        for import in &facts.imports {
            let relative = import.path.starts_with("./") || import.path.starts_with("../");
            let path = modules::clean(if relative { directory(&f.path) } else { "" }, &import.path);
            let mut edge = Relation {
                from_id: f.id.clone(),
                kind: "IMPORTS".into(),
                reason: "Solidity import directive".into(),
                evidence: vec![Evidence::new(
                    "import",
                    &f.path,
                    import.line,
                    import.line,
                    &import.path,
                )],
                ..Default::default()
            };
            if let Some(target) = files
                .get(path.as_str())
                .filter(|_| !import.path.starts_with('/'))
            {
                imports.push((import, target.path.as_str()));
                edge.to_id = target.id.clone();
                edge.confidence = 1.0;
                edge.relation_scope = "module".into();
                edge.target_kind = "file".into();
                edge.resolution = "import_resolved".into();
            } else {
                external.push((import, path));
                edge.to_id = format!("external:import:{}", import.path);
                edge.confidence = 0.8;
                edge.relation_scope = "external".into();
                edge.target_kind = "external".into();
                edge.resolution = "name_only".into();
                if relative {
                    edge.warning_codes.push("UNRESOLVED_RELATIVE_IMPORT".into());
                }
            }
            emit(edge);
        }
        Self {
            file_id: &f.id,
            facts,
            by_offset,
            names,
            imports,
            external,
        }
    }

    fn symbol(&self, name: &str, kind: &str, args: Option<usize>) -> Option<&'a Symbol> {
        unique(self.candidates(name, kind, args))
    }

    fn candidates<'b>(
        &'b self,
        name: &str,
        kind: &'b str,
        args: Option<usize>,
    ) -> impl Iterator<Item = &'a Symbol> + 'b {
        self.names
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |s| {
                let matches_kind = match kind {
                    "container" => matches!(s.kind.as_str(), "contract" | "library" | "interface"),
                    // A struct and an interface imported under the same name
                    // cannot be disambiguated by the shape of a call.
                    "receiver_type" => matches!(
                        s.kind.as_str(),
                        "contract" | "library" | "interface" | "struct" | "enum" | "type"
                    ),
                    _ => s.kind == kind,
                };
                matches_kind
                    && args.is_none_or(|arity| {
                        self.facts
                            .parameters
                            .get(&s.source_start_byte)
                            .map(Vec::len)
                            == Some(arity)
                    })
            })
    }
}

fn imported_name<'a>(import: &'a Import, local: &'a str) -> Option<&'a str> {
    if let Some(namespace) = &import.namespace {
        local.strip_prefix(namespace)?.strip_prefix('.')
    } else if import.names.is_empty() {
        Some(local)
    } else {
        import
            .names
            .iter()
            .find(|(alias, _)| alias == local)
            .map(|(_, original)| original.as_str())
    }
}

impl<'a> Index<'a> {
    fn visible(
        &self,
        path: &str,
        name: &str,
        kind: &str,
        args: Option<usize>,
    ) -> Option<&'a Symbol> {
        // Plain imports re-export their bindings. Track the current spelling
        // as well as the file so aliases remain scoped across import cycles.
        let mut pending = vec![(path, name)];
        let mut seen = HashSet::new();
        let mut found: Option<&Symbol> = None;
        while let Some((file, local)) = pending.pop() {
            if !seen.insert((file, local)) {
                continue;
            }
            let Some(scope) = self.scopes.get(file) else {
                continue;
            };
            let mut matches = scope.candidates(local, kind, args).peekable();
            if matches.peek().is_some() {
                let symbol = unique(matches)?;
                if found.is_some_and(|s| s.id != symbol.id) {
                    return None;
                }
                found = Some(symbol);
                continue;
            }
            for (import, target) in &scope.imports {
                if let Some(original) = imported_name(import, local) {
                    pending.push((*target, original));
                }
            }
        }
        found
    }

    fn member(
        &self,
        owner: &'a Symbol,
        name: &str,
        kind: &str,
        args: Option<usize>,
        access: Access,
    ) -> Option<&'a Symbol> {
        self.lookup_member(owner, name, kind, args, access).1
    }

    // A visible declaration in the contract hierarchy hides a free name,
    // even when no overload can be selected by kind and arity.
    fn lookup_member(
        &self,
        owner: &'a Symbol,
        name: &str,
        kind: &str,
        args: Option<usize>,
        access: Access,
    ) -> (bool, Option<&'a Symbol>) {
        let mut declared = false;
        let mut selected = None;
        let incomplete = self.incomplete.contains(owner.id.as_str());
        for container in lineage(&self.bases, owner)
            .into_iter()
            .skip(usize::from(access == Access::Super))
        {
            let qualified = format!("{}.{name}", container.name);
            let scope = &self.scopes[container.file_path.as_str()];
            let local = access == Access::Local && container.id == owner.id;
            let visible =
                |symbol: &&Symbol| match scope.facts.restricted.get(&symbol.source_start_byte) {
                    Some(RestrictedVisibility::Private) => local,
                    Some(RestrictedVisibility::Internal) => access != Access::Instance,
                    None => true,
                };
            // Bare names hide free functions regardless of arity. For a
            // qualified receiver, only applicable members block extensions.
            if access == Access::Local {
                declared |= scope
                    .names
                    .get(qualified.as_str())
                    .is_some_and(|symbols| symbols.iter().any(visible));
            }
            let mut matches = scope
                .candidates(&qualified, kind, args)
                .filter(visible)
                .peekable();
            if matches.peek().is_none() {
                continue;
            }
            let Some(candidate) = unique(matches) else {
                return (true, None);
            };
            // A missing base can change the inherited target. Known members
            // still hide free functions and extensions, and can make a
            // same-arity local overload ambiguous.
            if incomplete && container.id != owner.id && selected.is_none() {
                return (true, None);
            }
            if kind != "method" {
                return (true, Some(candidate));
            }
            // A derived method hides only the same signature. A distinct
            // inherited overload of this arity leaves the call ambiguous.
            if let Some(derived) = selected {
                if !self.same_signature(derived, candidate) {
                    return (true, None);
                }
            } else {
                selected = Some(candidate);
            }
        }
        (declared || selected.is_some(), selected)
    }

    fn same_signature(&self, left: &Symbol, right: &Symbol) -> bool {
        let parameters = |s: &Symbol| {
            self.scopes[s.file_path.as_str()]
                .facts
                .parameters
                .get(&s.source_start_byte)
        };
        let (Some(a), Some(b)) = (parameters(left), parameters(right)) else {
            return false;
        };
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(a, b)| self.same_parameter(left, right, a.parts(), b.parts()))
    }

    fn same_parameter(&self, left: &Symbol, right: &Symbol, a: &[String], b: &[String]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| {
                match (
                    self.parameter_type(&left.file_path, self.owner(left), a),
                    self.parameter_type(&right.file_path, self.owner(right), b),
                ) {
                    (Some(a), Some(b)) => a == b,
                    (None, None) => {
                        !a.is_empty() && a == b && self.same_unresolved_type(left, right, a)
                    }
                    _ => false,
                }
            })
    }

    fn accepts_receiver(
        &self,
        declared_at: &Symbol,
        ty: &TypeRef,
        method: &Symbol,
        parameter: &TypeRef,
    ) -> bool {
        let (Some(actual), Some(expected)) = (ty.plain(), parameter.plain()) else {
            return self.same_parameter(declared_at, method, ty.parts(), parameter.parts());
        };
        let (actual, expected) = (canonical(actual), canonical(expected));
        if elementary(actual) || elementary(expected) {
            return actual == expected || can_widen(actual, expected);
        }
        if self.same_parameter(declared_at, method, ty.parts(), parameter.parts()) {
            return true;
        }
        match (
            self.receiver_type(declared_at, actual),
            self.receiver_type(method, expected),
        ) {
            (Some(derived), Some(base)) => lineage(&self.bases, derived)
                .iter()
                .any(|ancestor| ancestor.id == base.id),
            _ => false,
        }
    }

    // Function types have no declaration of their own. For
    // identical spellings, check that their constituent names agree too.
    fn same_unresolved_type(&self, left: &Symbol, right: &Symbol, ty: &str) -> bool {
        re!(r"[a-zA-Z_$][\w$]*(?:\.[a-zA-Z_$][\w$]*)*")
            .find_iter(ty)
            .all(|token| {
                let name = token.as_str();
                if matches!(
                    name,
                    "mapping"
                        | "function"
                        | "internal"
                        | "external"
                        | "pure"
                        | "view"
                        | "payable"
                        | "returns"
                        | "storage"
                        | "memory"
                        | "calldata"
                ) {
                    return true;
                }
                let key = |s: &Symbol| self.type_key(&s.file_path, self.owner(s), name);
                match (key(left), key(right)) {
                    (Some(a), Some(b)) => a == b,
                    (None, None) => {
                        self.external_origin(&left.file_path, name)
                            .is_some_and(|origin| {
                                Some(origin) == self.external_origin(&right.file_path, name)
                            })
                    }
                    _ => false,
                }
            })
    }

    // A missing dependency is comparable by its import path and original
    // member name. Re-exports may supply it, but conflicting origins cannot.
    fn external_origin<'b>(&'b self, path: &'b str, name: &'b str) -> Option<(&'b str, &'b str)> {
        let mut pending = vec![(path, name)];
        let mut seen = HashSet::new();
        let mut origin = None;
        while let Some((path, local)) = pending.pop() {
            if !seen.insert((path, local)) {
                continue;
            }
            let scope = self.scopes.get(path)?;
            if scope
                .candidates(local, "receiver_type", None)
                .next()
                .is_some()
            {
                // An unsuccessful lookup in the presence of a declaration
                // is ambiguous, not a missing external dependency.
                return None;
            }
            for (import, target) in &scope.external {
                if let Some(name) = imported_name(import, local) {
                    let pair = (target.as_str(), name);
                    if origin.is_some_and(|previous| previous != pair) {
                        return None;
                    }
                    origin = Some(pair);
                }
            }
            for (import, target) in &scope.imports {
                if let Some(name) = imported_name(import, local) {
                    pending.push((*target, name));
                }
            }
        }
        // Without an import, only identical names from the same source
        // unit have a common lexical origin.
        origin.or(Some((path, name)))
    }

    // Imported aliases can name the same missing dependency. Compare
    // only the element name by origin and keep the full array shape.
    fn parameter_type<'b>(
        &'b self,
        path: &'b str,
        owner: Option<&'a Symbol>,
        ty: &'b str,
    ) -> Option<ParameterType<'b>> {
        if let Some((id, dimensions)) = self.type_key(path, owner, ty) {
            return Some(ParameterType::Known(id, dimensions));
        }
        let (name, dimensions) = ty.split_at(ty.find('[').unwrap_or(ty.len()));
        let name = name.trim();
        if !re!(r"^[a-zA-Z_$][\w$]*(?:\.[a-zA-Z_$][\w$]*)*$").is_match(name) {
            return None;
        }
        let (source, original) = self.external_origin(path, name)?;
        (source != path).then_some(ParameterType::External(source, original, dimensions))
    }

    // Compare elementary aliases by their canonical spelling and named
    // types by declaration identity. Preserve the array dimensions.
    fn type_key<'b>(
        &'b self,
        path: &str,
        owner: Option<&'a Symbol>,
        ty: &'b str,
    ) -> Option<(&'b str, &'b str)> {
        let (base, dimensions) = ty.split_at(ty.find('[').unwrap_or(ty.len()));
        let base = canonical(base.trim());
        if elementary(base) {
            return Some((base, dimensions));
        }
        let symbol = self.type_in_scope(path, owner, base)?;
        Some((&symbol.id, dimensions))
    }

    fn owner(&self, symbol: &Symbol) -> Option<&'a Symbol> {
        let (name, _) = symbol.qualified_name.split_once('.')?;
        self.scopes[symbol.file_path.as_str()].symbol(name, "container", None)
    }

    fn receiver_type(&self, declared_at: &Symbol, ty: &str) -> Option<&'a Symbol> {
        self.type_in_scope(&declared_at.file_path, self.owner(declared_at), ty)
    }

    fn type_in_scope(&self, path: &str, owner: Option<&'a Symbol>, ty: &str) -> Option<&'a Symbol> {
        if let Some((prefix, name)) = ty.rsplit_once('.') {
            // A nested struct can be qualified by an imported contract alias.
            if let Some(container) = self.visible(path, prefix, "container", None) {
                return self.member(container, name, "receiver_type", None, Access::Qualified);
            }
        } else if let Some(owner) = owner {
            let (declared, target) =
                self.lookup_member(owner, ty, "receiver_type", None, Access::Local);
            if declared {
                return target;
            }
        }
        self.visible(path, ty, "receiver_type", None)
    }

    // Each hop uses the imports of the declaration that introduced its type,
    // even for an inherited field. Only bounded static paths reach this walk.
    fn struct_receiver<'b>(
        &'b self,
        mut declared_at: &'b Symbol,
        mut ty: &'b TypeRef,
        members: impl Iterator<Item = &'b str>,
    ) -> Option<(&'b Symbol, &'b TypeRef)> {
        let mut seen = HashSet::new();
        for member in members {
            let structure = self.receiver_type(declared_at, ty.plain()?)?;
            if !seen.insert(structure.id.as_str()) {
                return None;
            }
            let facts = self.scopes[structure.file_path.as_str()].facts;
            ty = facts
                .structs
                .get(&structure.source_start_byte)?
                .get(member)?
                .as_ref()?;
            declared_at = structure;
        }
        Some((declared_at, ty))
    }

    fn overload_key<'b>(&'b self, decl: &Symbol, ty: &'b TypeRef) -> Option<(&'b str, &'b str)> {
        let ty = ty.plain()?;
        let (base, dims) = ty.split_at(ty.find('[').unwrap_or(ty.len()));
        let base = canonical(base.trim());
        if !dims.bytes().all(|b| matches!(b, b'[' | b']' | b' ')) {
            return None;
        }
        if scalar(base) || (!dims.is_empty() && elementary(base)) {
            return Some((base, dims));
        }
        let structure = self.receiver_type(decl, base)?;
        (structure.kind == "struct").then_some((&structure.id, dims))
    }

    // Restrict refinement to a complete local overload set. In Solidity
    // an exact argument type does not outrank another applicable widening.
    fn local_overload(&self, from: &Symbol, owner: &Symbol, site: &Site) -> Option<&'a Symbol> {
        let Kind::Call {
            first_argument: Some((root, members)),
            args,
            ..
        } = &site.kind
        else {
            return None;
        };
        if self.incomplete.contains(owner.id.as_str())
            || self
                .bases
                .get(owner.id.as_str())
                .is_some_and(|bases| !bases.is_empty())
        {
            return None;
        }
        // Solidity distinguishes structs by declaration and dynamic arrays by
        // element type. Reject fixed extents (constant folding), contract
        // conversions, and unresolved types. A second match on the first
        // argument must stay ambiguous regardless of the remaining arguments.
        let (decl, ty) = self.struct_receiver(from, root, members.split_terminator('.'))?;
        let actual = self.overload_key(decl, ty)?;
        let scope = self.scopes.get(owner.file_path.as_str())?;
        let name = format!("{}.{}", owner.name, site.name);
        let mut winner = None;
        let mut count = 0;
        for method in scope.candidates(&name, "method", Some(*args)) {
            if method
                .signature
                .split_whitespace()
                .any(|word| word == "external")
            {
                return None;
            }
            let param = scope
                .facts
                .parameters
                .get(&method.source_start_byte)?
                .first()?;
            let expected = self.overload_key(method, param)?;
            if actual.1 == expected.1 && can_widen(actual.0, expected.0) {
                return None;
            }
            count += 1;
            if actual == expected && winner.replace(method).is_some() {
                return None;
            }
        }
        (count > 1).then_some(winner).flatten()
    }

    // Literal conversion is contextual. Only select when the complete local
    // overload set consists of disjoint string, uint256 and bool parameters.
    // In particular, string/bytes and narrow integer choices need more facts.
    fn free_literal_overload(&self, path: &str, site: &Site) -> Option<&'a Symbol> {
        let Kind::Call {
            literal: Some(literal),
            args: 1,
            ..
        } = &site.kind
        else {
            return None;
        };
        let scope = self.scopes.get(path)?;
        if !scope.facts.imports.is_empty() {
            return None;
        }
        let mut winner = None;
        let mut count = 0;
        for f in scope.candidates(&site.name, "function", Some(1)) {
            let ty = canonical(
                scope
                    .facts
                    .parameters
                    .get(&f.source_start_byte)?
                    .first()?
                    .plain()?,
            );
            if !matches!(ty, "string" | "uint256" | "bool") {
                return None;
            }
            count += 1;
            if matches!(
                (literal, ty),
                (Literal::String, "string") | (Literal::Integer, "uint256")
            ) && winner.replace(f).is_some()
            {
                return None;
            }
        }
        (count > 1).then_some(winner).flatten()
    }

    fn target(&self, from: &Symbol, site: &Site) -> Option<&'a Symbol> {
        let path = from.file_path.as_str();
        let owner = self.owner(from);
        let (kind, args, local_type) = match &site.kind {
            Kind::Emit(n) => ("event", Some(*n), None),
            Kind::Modifier => ("modifier", None, None),
            Kind::Call {
                local_type, args, ..
            } => ("method", Some(*args), local_type.as_ref()),
            _ => return None,
        };
        let Some((receiver, name)) = site.name.rsplit_once('.') else {
            if let Some(owner) = owner {
                let (declared, target) =
                    self.lookup_member(owner, &site.name, kind, args, Access::Local);
                if declared {
                    if target.is_none() {
                        return self.local_overload(from, owner, site);
                    }
                    return target;
                }
            }
            if kind == "method" {
                if let Some(selected) = self.free_literal_overload(path, site) {
                    return Some(selected);
                }
            }
            return self.visible(
                path,
                &site.name,
                if kind == "method" { "function" } else { kind },
                args,
            );
        };
        if receiver == "super" {
            return self.member(owner?, name, kind, args, Access::Super);
        }
        let mut parts = receiver.split('.');
        let root = parts.next()?;
        // Explicit this uses the same external interface and extensions
        // as any other value of the enclosing contract's type.
        let this_type;
        let typed = if receiver == "this" {
            let contract = owner?;
            this_type = TypeRef::Single(contract.name.clone());
            Some((contract, &this_type))
        } else if let Some(ty) = local_type {
            Some((from, ty))
        } else if let Some(owner) = owner {
            let (declared, field) = self.lookup_member(owner, root, "field", None, Access::Local);
            if declared {
                let field = field?;
                let path = field.file_path.as_str();
                let ty = self.scopes[path].facts.fields.get(&field.qualified_name)?;
                Some((field, ty))
            } else {
                None
            }
        } else {
            None
        };
        let access = match &site.kind {
            Kind::Call { access, .. } => access.as_ref(),
            _ => None,
        };
        let Some((declared_at, ty)) = typed else {
            if access.is_some() {
                return None;
            }
            if let Some(container) = self.visible(path, receiver, "container", None) {
                let access = if owner.is_some_and(|o| o.id == container.id) {
                    Access::Local
                } else {
                    Access::Qualified
                };
                return self.member(container, name, kind, args, access);
            }
            return self.visible(
                path,
                &site.name,
                if kind == "method" { "function" } else { kind },
                args,
            );
        };
        let element;
        let ty = match access {
            Some(ReceiverAccess::Indexed(keys)) => {
                let TypeRef::Mapping(parts) = ty else {
                    return None;
                };
                if parts.len() != keys + 1 {
                    return None;
                }
                element = TypeRef::Single(parts.last()?.clone());
                &element
            }
            Some(ReceiverAccess::Conversion) => {
                // A function returning an unrelated instance has the same
                // shape as IToken(addr). Require a visible contract or
                // interface and reject callable or value shadowing.
                if !elementary(canonical(root)) {
                    let container = self.receiver_type(from, root)?;
                    if !matches!(container.kind.as_str(), "interface" | "contract")
                        || self.visible(path, root, "function", None).is_some()
                        || owner.is_some_and(|o| {
                            ["method", "field"]
                                .iter()
                                .any(|k| self.lookup_member(o, root, k, None, Access::Local).0)
                        })
                    {
                        return None;
                    }
                }
                ty
            }
            None => ty,
        };
        // Preserve the terminal member's declaration scope for both direct
        // methods and using-for extensions. An unknown path never becomes an
        // import namespace or a wildcard extension receiver.
        let (declared_at, ty) = if root != receiver {
            if !matches!(site.kind, Kind::Call { .. }) {
                return None;
            }
            self.struct_receiver(declared_at, ty, parts)?
        } else {
            (declared_at, ty)
        };
        let source = declared_at.file_path.as_str();
        if let Some(container) = ty
            .plain()
            .and_then(|name| self.receiver_type(declared_at, name))
            .filter(|s| matches!(s.kind.as_str(), "interface" | "contract" | "library"))
        {
            let (matched, target) =
                self.lookup_member(container, name, kind, args, Access::Instance);
            if matched {
                return target;
            }
        }
        if ty.plain() == Some("") {
            return None;
        }
        let arity = args? + 1;
        unique(
            owner
                .map(|s| s.id.as_str())
                .into_iter()
                .chain([self.scopes[path].file_id])
                .filter_map(|id| self.extensions.get(id))
                .flatten()
                .filter_map(|extension| {
                    let wildcard = extension.target.plain() == Some("*");
                    let parts = ty.parts();
                    if !wildcard && extension.target.parts().len() != parts.len() {
                        return None;
                    }
                    // A direct receiver can name an external dependency. Only
                    // struct paths need a known terminal type for a wildcard.
                    if !wildcard || root != receiver {
                        for (i, part) in parts.iter().enumerate() {
                            let key = self.parameter_type(source, self.owner(declared_at), part)?;
                            if root != receiver && matches!(key, ParameterType::External(..)) {
                                return None;
                            }
                            if !wildcard
                                && self.parameter_type(
                                    path,
                                    extension.owner,
                                    &extension.target.parts()[i],
                                )? != key
                            {
                                return None;
                            }
                        }
                    }
                    Some(extension.library)
                })
                // Solidity libraries cannot inherit. Consider all overloads
                // together so ambiguity in one library is never discarded.
                .flat_map(|library| {
                    let scope = &self.scopes[library.file_path.as_str()];
                    let qualified = format!("{}.{name}", library.name);
                    scope
                        .candidates(&qualified, "method", Some(arity))
                        .filter(move |method| {
                            let offset = method.source_start_byte;
                            !matches!(
                                scope.facts.restricted.get(&offset),
                                Some(RestrictedVisibility::Private)
                            ) && scope
                                .facts
                                .parameters
                                .get(&offset)
                                .and_then(|parameters| parameters.first())
                                .is_some_and(|first| {
                                    self.accepts_receiver(declared_at, ty, method, first)
                                })
                        })
                }),
        )
    }
}

pub(super) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let files: HashMap<_, _> = inv
        .files
        .iter()
        .filter(|f| f.language == "Solidity")
        .map(|f| (f.path.as_str(), f))
        .collect();
    if files.is_empty() {
        return;
    }
    let mut index = Index::default();
    let sources: Vec<_> = inv
        .files
        .iter()
        .filter_map(|f| Some((f, f.solidity.as_deref()?)))
        .collect();
    for &(f, facts) in &sources {
        index
            .scopes
            .insert(&f.path, Scope::new(f, facts, &files, emit));
    }
    // Bind all base classes and extensions before inspecting methods,
    // regardless of file order or declaration order within each contract.
    for declarations in [true, false] {
        if !declarations {
            index.bases = linearize(std::mem::take(&mut index.bases), &mut index.incomplete);
        }
        for &(f, facts) in &sources {
            let scope = &index.scopes[f.path.as_str()];
            for site in &facts.sites {
                if matches!(site.kind, Kind::Base | Kind::Using(_)) != declarations {
                    continue;
                }
                let from = site.from.and_then(|pos| scope.by_offset.get(&pos).copied());
                if site.from.is_some() && from.is_none() {
                    continue;
                }
                let source = from.map_or(f.id.as_str(), |s| s.id.as_str());
                let (to, kind, reason) = match &site.kind {
                    Kind::Base | Kind::Using(_) => {
                        let Some(container) = index.visible(&f.path, &site.name, "container", None)
                        else {
                            if matches!(site.kind, Kind::Base) {
                                index.incomplete.insert(source);
                            }
                            continue;
                        };
                        if let Kind::Using(ty) = &site.kind {
                            if container.kind != "library" {
                                continue;
                            }
                            index.extensions.entry(source).or_default().push(Extension {
                                target: ty,
                                library: container,
                                owner: from,
                            });
                            (container, "USES_TYPE", "Solidity using-for directive")
                        } else {
                            index.bases.entry(source).or_default().push(container);
                            (container, "INHERITS", "Solidity inheritance specifier")
                        }
                    }
                    _ => {
                        let Some(target) = from.and_then(|s| index.target(s, site)) else {
                            continue;
                        };
                        match site.kind {
                            Kind::Emit(_) => (target, "EMITS", "Solidity emit statement"),
                            Kind::Modifier => (target, "CALLS", "Solidity modifier invocation"),
                            _ => (target, "CALLS", "Solidity function call"),
                        }
                    }
                };
                if !inv.full && kind != "CALLS" {
                    continue;
                }
                let (scope, resolution) = if f.path == to.file_path {
                    ("file", "exact")
                } else {
                    ("module", "import_resolved")
                };
                let mut r = Relation {
                    record_type: "relation",
                    from_id: source.into(),
                    to_id: to.id.clone(),
                    kind: kind.into(),
                    confidence: 0.9,
                    reason: reason.into(),
                    relation_scope: scope.into(),
                    resolution: resolution.into(),
                    target_kind: "symbol".into(),
                    provenance: "EXTRACTED".into(),
                    ..Default::default()
                };
                r.evidence.push(Evidence::new(
                    "solidity_reference",
                    &f.path,
                    site.line,
                    site.line,
                    &site.name,
                ));
                emit(r);
            }
        }
    }
}

#[test]
fn solidity_scalar_argument_overloads_are_lexical_and_cacheable() {
    let source = b"contract Ledger {
function charge(uint n) internal pure returns (uint) { return n; }
function charge(bool n) internal pure returns (uint) { return n ? 1 : 2; }
function quote(uint256 price) public pure returns (uint) { return charge(price); }
function refund(bool flag) public pure returns (uint) { return charge(flag); }
function unknown(uint n) public pure returns (uint) { return charge(n + 1); }
function widened(uint8 n) internal pure returns (uint) { return n; }
function widened(uint n) internal pure returns (uint) { return n; }
function ambiguous(uint8 n) public pure returns (uint) { return widened(n); }
struct Item { uint n; }
struct Other { uint n; }
struct Bucket { Item[] items; }
function find(Item[] memory a, uint n) internal {}
function find(Other[] memory a, uint n) internal {}
function lookup(Bucket memory b) internal { find(b.items, 2); }
function same(Item memory a, bool n) internal {}
function same(Item memory a, uint n) internal {}
function undecided(Item memory a) internal { same(a, 2); }
function untyped(Bucket memory b) internal { find(b.unknown, 2); }
}";
    let mut file = File {
        path: "Ledger.sol".into(),
        language: "Solidity".into(),
        content: source.to_vec(),
        ..Default::default()
    };
    let parsed = crate::syntax::parse(&file.path, "Solidity", source);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let raw = serde_json::to_vec(&parsed.solidity.unwrap()).unwrap();
    let facts: Facts = serde_json::from_slice(&raw).unwrap();
    file.symbols = crate::symbols::records("local/test", &file, parsed.entities);
    let mut index = Index::default();
    index.scopes.insert(
        &file.path,
        Scope::new(&file, &facts, &HashMap::new(), &mut |_| {}),
    );
    let owner = file.symbols.iter().find(|s| s.name == "Ledger").unwrap();
    for (line, expected) in [
        (4, Some(2)),
        (5, Some(3)),
        (6, None),
        (9, None),
        (15, Some(13)),
        (18, None),
        (19, None),
    ] {
        let site = facts.sites.iter().find(|s| s.line == line).unwrap();
        let target = index.local_overload(
            index.scopes[file.path.as_str()].by_offset[&site.from.unwrap()],
            owner,
            site,
        );
        assert_eq!(target.map(|t| t.start_line), expected, "line {line}");
    }
}

#[test]
fn solidity_constructed_receivers_and_free_literal_overloads() {
    let src = br#"function pick(uint x) pure returns(uint){return 1;}
function pick(string memory x) pure returns(uint){return 2;}
function narrow(uint8 x) pure returns(uint){return 1;}
function narrow(uint x) pure returns(uint){return 2;}
contract A { function ping() public {} }
contract B { function ping() public {} }
contract Caller {
function run() external {
  (new A{salt: hex"00"}()).ping();
  new B().ping();
  pick(1);
  pick("two");
  narrow(2);
  pick(1 + 1);
  factory(new A()).ping();
  A(address(1)).ping();
  aByOwner[msg.sender].ping();
  bByOwner[msg.sender][1].ping();
  bByOwner[msg.sender].ping();
  missing[msg.sender].ping();
  A(address(1), address(2)).ping();
}
mapping(address=>A) aByOwner;
mapping(address=>mapping(uint=>B)) bByOwner;
}"#;
    let mut file = File {
        path: "Test.sol".into(),
        language: "Solidity".into(),
        content: src.to_vec(),
        ..Default::default()
    };
    let parsed = crate::syntax::parse(&file.path, "Solidity", src);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let raw = serde_json::to_vec(&parsed.solidity.unwrap()).unwrap();
    let facts: Facts = serde_json::from_slice(&raw).unwrap();
    file.symbols = crate::symbols::records("local/test", &file, parsed.entities);
    let mut index = Index::default();
    index.scopes.insert(
        &file.path,
        Scope::new(&file, &facts, &HashMap::new(), &mut |_| {}),
    );
    let from = file.symbols.iter().find(|s| s.name == "run").unwrap();
    let mut pairs = facts
        .sites
        .iter()
        .filter_map(|s| index.target(from, s).map(|t| (s.line, t.start_line)))
        .collect::<Vec<_>>();
    pairs.sort_unstable();
    assert_eq!(
        pairs,
        [(9, 5), (10, 6), (11, 1), (12, 2), (16, 5), (17, 5), (18, 6)]
    );
}

#[test]
fn solidity_postfix_members_bind_before_surrounding_operators() {
    let src = br#"interface Check { function ok() external view returns (bool); }
library Flags { function count(bool b) internal pure returns(uint) { return b ? 1 : 0; } }
contract Handler {
function run(Check c, bool b, uint n) external view returns (uint) {
    bool yes = b || c.ok();
    bool no = !c.ok();
    uint result = n + Flags.count(b);
    (b || c).ok();
    (b ? c : c).ok();
    return result;
}
}"#;
    let mut file = File {
        path: "Handler.sol".into(),
        language: "Solidity".into(),
        content: src.to_vec(),
        ..Default::default()
    };
    let parsed = crate::syntax::parse(&file.path, "Solidity", src);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let facts: Facts =
        serde_json::from_slice(&serde_json::to_vec(&parsed.solidity).unwrap()).unwrap();
    file.symbols = crate::symbols::records("local/test", &file, parsed.entities);
    let mut index = Index::default();
    index.scopes.insert(
        &file.path,
        Scope::new(&file, &facts, &HashMap::new(), &mut |_| {}),
    );
    let from = file.symbols.iter().find(|s| s.name == "run").unwrap();
    let pairs: Vec<_> = facts
        .sites
        .iter()
        .filter_map(|site| {
            index
                .target(from, site)
                .map(|t| (site.line, t.qualified_name.as_str()))
        })
        .collect();
    assert_eq!(
        pairs,
        [(5, "Check.ok"), (6, "Check.ok"), (7, "Flags.count")]
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(path: &str, content: &str) -> File {
        File {
            id: path.into(),
            path: path.into(),
            language: "Solidity".into(),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn local_and_imported_types_stay_in_scope() {
        let mut inv = Inventory {
            full: true,
            files: vec![
                source(
                    "app/Main.sol",
                    r#"
                    import "../core.sol" as Lib;
                    import {Parent as Base} from "../parent.sol";
                    import "vendor/Missing.sol";
                    contract Main is Base {
                        function run(Lib.Service service) external {
                            service.save(1);
                            { Lib.Other service; service.save(); }
                            service.save(2);
                            other.save();
                            inherited();
                            // phantom();
                            string memory example = "phantom()";
                        }
                    }
                "#,
                ),
                source(
                    "core.sol",
                    r#"
                    contract Service {
                        function save(uint n) external {}
                        function save() external {}
                    }
                    interface Other { function save() external; }
                "#,
                ),
                source(
                    "parent.sol",
                    r#"
                    import {Other as Target} from "./core.sol";
                    contract Parent {
                        Target other;
                        function inherited() internal {}
                    }
                "#,
                ),
                source(
                    "unrelated.sol",
                    "function phantom() {} contract Service { function save(uint n) external {} }",
                ),
            ],
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut targets = Vec::new();
        let mut missing = false;
        resolve(&inv, &mut |edge| {
            if edge.kind == "CALLS" {
                let to = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.id == edge.to_id)
                    .unwrap();
                targets.push((
                    to.file_path.as_str(),
                    to.qualified_name.as_str(),
                    to.signature.as_str(),
                ));
            }
            if edge.target_kind == "external" && edge.to_id == "external:import:vendor/Missing.sol"
            {
                missing = true;
            }
        });
        assert!(missing);
        assert_eq!(
            targets,
            [
                ("core.sol", "Service.save", "function save(uint n) external"),
                ("core.sol", "Other.save", "function save() external"),
                ("core.sol", "Service.save", "function save(uint n) external"),
                ("core.sol", "Other.save", "function save() external"),
                (
                    "parent.sol",
                    "Parent.inherited",
                    "function inherited() internal"
                ),
            ]
        );
    }

    fn edges(files: Vec<File>) -> Vec<String> {
        profile_edges(files, true)
    }

    fn profile_edges(files: Vec<File>, full: bool) -> Vec<String> {
        let mut inv = Inventory {
            full,
            files,
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut names = HashMap::new();
        for file in &inv.files {
            names.insert(&file.id, &file.path);
            for symbol in &file.symbols {
                names.insert(&symbol.id, &symbol.qualified_name);
            }
        }
        let mut edges = Vec::new();
        resolve(&inv, &mut |r| {
            if r.kind != "IMPORTS" {
                edges.push(format!(
                    "{} {} {}",
                    names[&r.from_id], r.kind, names[&r.to_id]
                ));
            }
        });
        edges
    }

    #[test]
    fn inheritance_arguments_belong_to_the_child_in_both_profiles() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "App.sol",
                        r#"
                        import {initial as feed} from "./Inputs.sol";
                        import "./Helpers.sol" as Helpers;
                        function seed() pure returns (uint) { return 1; }
                        contract Base { constructor(uint value) {} }
                        contract Child is Base(seed()) {}
                        contract Explicit is Base(Helpers.pack({a: feed(), b: seed()})) {
                            constructor() { seed(); }
                        }
                        contract Body is Base { constructor() Base(seed()) {} }
                        contract Unresolved is Base(notImported()) {}
                        "#,
                    ),
                    source(
                        "Inputs.sol",
                        r#"
                        function initial() pure returns (uint) { return 2; }
                        function notImported() pure returns (uint) { return 3; }
                        "#,
                    ),
                    source(
                        "Helpers.sol",
                        "function pack(uint a, uint b) pure returns (uint) { return a + b; }",
                    ),
                ],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "Child CALLS seed",
                    "Explicit CALLS pack",
                    "Explicit CALLS initial",
                    "Explicit CALLS seed",
                    "Explicit.constructor CALLS seed",
                    "Body.constructor CALLS seed",
                ]
            );
            assert_eq!(
                rows.iter()
                    .filter(|row| row.ends_with(" INHERITS Base"))
                    .count(),
                if full { 4 } else { 0 }
            );
        }
    }

    #[test]
    fn field_initializers_own_calls_in_both_profiles() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "App.sol",
                        r#"
                    import "./Lib.sol";
                    contract App {
                        uint x = init();
                        uint y = Lib.doubleIt(init());
                        uint z = service.read();
                        string label = "init()";
                        uint unused; // init()
                        Service service;
                        function init() internal pure returns (uint) { return 1; }
                        constructor() { x = init(); }
                    }
                "#,
                    ),
                    source(
                        "Lib.sol",
                        r#"
                    interface Service { function read() external returns (uint); }
                    library Lib { function doubleIt(uint n) internal pure returns (uint) { return n * 2; } }
                    function init() pure returns (uint) { return 0; }
                "#,
                    ),
                ],
                full,
            );
            assert_eq!(
                rows,
                [
                    "App.x CALLS App.init",
                    "App.y CALLS Lib.doubleIt",
                    "App.y CALLS App.init",
                    "App.z CALLS Service.read",
                    "App.constructor CALLS App.init",
                ]
            );
        }
    }

    #[test]
    fn c3_precedes_shared_ancestors_and_looks_past_other_overloads() {
        let actual = edges(vec![source(
            "Diamond.sol",
            r#"
            contract A {
                function f() internal virtual {}
                function g(uint n) internal {}
            }
            contract B is A { function f() internal virtual override {} }
            contract C is A {}
            contract D is B, C {
                function f() internal override(B,A) { super.f(); }
                function g() internal {}
                function test() public { g(1); g(); g(1,2); }
            }
            contract E is D { function run() public { g(2); } }
        "#,
        )]);
        let calls: Vec<_> = actual
            .iter()
            .map(String::as_str)
            .filter(|e| e.contains(" CALLS "))
            .collect();
        assert_eq!(
            calls,
            [
                "D.f CALLS B.f",
                "D.test CALLS A.g",
                "D.test CALLS D.g",
                "E.run CALLS A.g"
            ]
        );
    }

    #[test]
    fn function_pointers_shadow_bare_calls_only_in_their_scope() {
        let rows = edges(vec![
            source("Imported.sol", "function imported() pure {}"),
            source(
                "Calls.sol",
                r#"
                import "./Imported.sol";
                function free() pure {}
                function outside(function() internal free) { free(); }
                contract Calls {
                    function f() public {}
                    function run(function() internal f, function() internal imported) internal {
                        f();
                        imported();
                        free();
                    }
                    function qualified(function() internal f) internal {
                        this.f();
                    }
                    function nested() internal {
                        f();
                        { function() internal f = free; f(); }
                        f();
                        imported();
                    }
                    function result() internal returns (function() internal f) {
                        f = free;
                        f();
                    }
                }
                "#,
            ),
        ]);
        assert_eq!(
            rows,
            [
                "Calls.run CALLS free",
                "Calls.qualified CALLS Calls.f",
                "Calls.nested CALLS Calls.f",
                "Calls.nested CALLS Calls.f",
                "Calls.nested CALLS imported",
            ]
        );
    }

    #[test]
    fn local_receiver_hides_import_namespace_until_block_exit() {
        let rows = edges(vec![
            source("Lib.sol", "library Util { function save() internal {} }"),
            source(
                "App.sol",
                r#"
                import "./Lib.sol" as Lib;
                interface Service { function save() external; }
                struct Wrapper { Service Util; }
                function test(Wrapper memory wrapper) {
                    { Wrapper memory Lib = wrapper; Lib.Util.save(); }
                    Lib.Util.save();
                }
                "#,
            ),
        ]);
        assert_eq!(rows, ["test CALLS Service.save", "test CALLS Util.save"]);
    }

    #[test]
    fn visible_state_fields_hide_namespace_prefixes_in_both_profiles() {
        for full in [false, true] {
            let rows = profile_edges(vec![
                source("App.sol", r#"
                    import "./Lib.sol" as Lib;
                    import "./Base.sol";
                    contract Local {
                        function run() internal { Lib.Util.save(); }
                        Wrapper private Lib;
                    }
                    contract Child is Base {
                        function run() internal { Lib.Util.save(); }
                    }
                    contract Grandchild is Child {
                        uint x = Lib.Util.save();
                    }
                    contract Visible is PrivateBase {
                        function run() internal { Lib.Util.save(); }
                    }
                    contract Direct {
                        Service Lib;
                        function run() internal { Lib.save(); }
                    }
                    contract Sibling {
                        Wrapper Util;
                        function run() internal { Lib.Util.save(); }
                    }
                "#),
                source("Base.sol", r#"
                    interface Service { function save() external returns (uint); }
                    struct Wrapper { Service Util; }
                    contract Base { Wrapper internal Lib; }
                    contract PrivateBase { Wrapper private Lib; }
                "#),
                source("Lib.sol", "library Util { function save() internal pure returns (uint) { return 0; } }"),
            ], full);
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "Local.run CALLS Service.save",
                    "Child.run CALLS Service.save",
                    "Grandchild.x CALLS Service.save",
                    "Visible.run CALLS Util.save",
                    "Direct.run CALLS Service.save",
                    "Sibling.run CALLS Util.save",
                ]
            );
        }
    }

    #[test]
    fn struct_paths_use_each_declarations_own_imports() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "Child.sol",
                        r#"
                    import {Base as Parent} from "./Base.sol";
                    import "./Wrong.sol";
                    contract Child is Parent {
                        function run(Pair memory p, Parent.Pair memory q) internal {
                            field.box.client.save();
                            p.box.client.save();
                            q.box.client.save();
                        }
                    }
                "#,
                    ),
                    source(
                        "Base.sol",
                        r#"
                    import {Wrapper as Box} from "./Wrapper.sol";
                    contract Base {
                        struct Pair { Box box; }
                        Pair internal field;
                    }
                "#,
                    ),
                    source(
                        "Wrapper.sol",
                        r#"
                    import "./Api.sol" as Api;
                    struct Wrapper { Api.Service client; }
                "#,
                    ),
                    source("Api.sol", "interface Service { function save() external; }"),
                    source(
                        "Wrong.sol",
                        r#"
                    interface Wrong { function save() external; }
                    struct Box { Wrong client; }
                    struct Pair { Box box; }
                "#,
                    ),
                ],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(calls, ["Child.run CALLS Service.save"; 3]);
        }
    }

    #[test]
    fn unresolved_struct_paths_never_fall_back_to_imported_namespaces() {
        let rows = edges(vec![
            source("Lib.sol", "library Util { function save() internal {} }"),
            source("Other.sol", "struct Duplicate { uint Util; } struct Clash { uint n; }"),
            source("Defs.sol", "struct Duplicate { Service Util; } interface Service { function save() external; } interface Clash { function save() external; }"),
            source("App.sol", r#"
                import "./Lib.sol" as Lib;
                import "./Other.sol";
                import "./Defs.sol";
                struct Bad { Service Util; Service Util; }
                struct Conflict { Clash Util; }
                struct Loop { Loop next; Service Util; }
                struct Missing { Service other; }
                contract Unknown {
                    function bad(Bad memory Lib) internal { Lib.Util.save(); }
                    function clash(Conflict memory Lib) internal { Lib.Util.save(); }
                    function ambiguous(Duplicate memory Lib) internal { Lib.Util.save(); }
                    function missing(Missing memory Lib) internal { Lib.Util.save(); }
                    function cycle(Loop memory Lib) internal { Lib.next.Util.save(); }
                    function unresolved() internal { Lib.Util.save(); }
                    Missing Lib;
                }
            "#),
        ]);
        assert!(rows.is_empty(), "{rows:?}");
    }

    #[test]
    fn struct_paths_are_bounded_and_require_a_known_terminal_type() {
        let mut code = String::from(
            "interface Api { function save() external; }
             struct S0 { Api client; }
             struct Unknown { Missing client; }
             library Fallback { function save(uint x) internal {} }
             contract App {
                 using Fallback for *;
                 function unknown(Unknown memory x) internal { x.client.save(); }
             }",
        );
        for i in 1..=15 {
            code += &format!("struct S{i} {{ S{} next; }}", i - 1);
        }
        for i in [14, 15] {
            code += &format!(
                "function run{i}(S{i} memory x) {{ x{}.client.save(); }}",
                ".next".repeat(i)
            );
        }
        let rows = edges(vec![source("Bounded.sol", &code)]);
        assert_eq!(rows, ["App USES_TYPE Fallback", "run14 CALLS Api.save"]);
    }

    #[test]
    fn declaration_initializers_and_try_handlers_see_outer_bindings() {
        let rows = edges(vec![source(
            "Scopes.sol",
            r#"
            contract Scopes {
                function f() internal returns (function() internal) {}
                function get() external returns (function() external) {}
                function init() internal {
                    function() internal f = f();
                    f();
                }
                function test() internal {
                    try this.get() returns (function() external f) { f(); }
                    catch { f(); }
                    f();
                }
            }
            "#,
        )]);
        assert_eq!(
            rows,
            [
                "Scopes.init CALLS Scopes.f",
                "Scopes.test CALLS Scopes.get",
                "Scopes.test CALLS Scopes.f",
                "Scopes.test CALLS Scopes.f",
            ]
        );
    }

    #[test]
    fn private_ancestors_neither_bind_nor_shadow_free_functions() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "Child.sol",
                        r#"
                    import "./Base.sol";
                    function f() pure {}
                    function hidden() pure {}
                    contract Child is Base {
                        function run() internal { f(); hidden(); visible(); }
                        function invalid(Base other) internal {
                            super.f(); this.f(); other.f(); Base.f(); service.read();
                        }
                    }
                "#,
                    ),
                    source(
                        "Base.sol",
                        r#"
                    interface Service { function read() external; }
                    contract Base {
                        Service private service;
                        uint private hidden;
                        function f() private pure {}
                        function visible() /* private */ internal pure {}
                        function own() internal { f(); service.read(); }
                    }
                "#,
                    ),
                ],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "Child.run CALLS f",
                    "Child.run CALLS hidden",
                    "Child.run CALLS Base.visible",
                    "Base.own CALLS Base.f",
                    "Base.own CALLS Service.read",
                ]
            );
        }
    }

    #[test]
    fn instance_calls_skip_internal_methods_before_trying_extensions() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![source(
                    "Calls.sol",
                    r#"
                    contract Base {
                        function f() internal {}
                        function g() public {}
                        function hidden() internal {}
                    }
                    library Lib {
                        function f(T t) internal {}
                        function g(T t) internal {}
                    }
                    contract T is Base {
                        using Lib for T;
                        function direct(T t) internal {
                            t.f(); t.g(); t.hidden();
                            this.f(); this.g(); this.hidden();
                        }
                        function qualified() internal { f(); super.f(); Base.f(); Lib.f(this); }
                    }
                    struct Wrapper { T value; }
                    contract Client {
                        using Lib for T;
                        T target;
                        function run(Wrapper memory w) internal { target.f(); w.value.f(); }
                    }
                    "#,
                )],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "T.direct CALLS Lib.f",
                    "T.direct CALLS Base.g",
                    "T.direct CALLS Lib.f",
                    "T.direct CALLS Base.g",
                    "T.qualified CALLS Base.f",
                    "T.qualified CALLS Base.f",
                    "T.qualified CALLS Base.f",
                    "T.qualified CALLS Lib.f",
                    "Client.run CALLS Lib.f",
                    "Client.run CALLS Lib.f",
                ]
            );
        }
    }

    #[test]
    fn private_overloads_do_not_block_visible_ancestors_or_siblings() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![source(
                    "Types.sol",
                    r#"
                contract Root { function run(uint x) internal {} }
                contract Base is Root {
                    function run(string memory x) private {}
                    function save(uint x) private {}
                    function save(string memory x) public {}
                }
                contract Child is Base {
                    function work() internal {
                        run(1);
                        super.run(1);
                        save("ok");
                    }
                }
            "#,
                )],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "Child.work CALLS Root.run",
                    "Child.work CALLS Root.run",
                    "Child.work CALLS Base.save",
                ]
            );
        }
    }

    #[test]
    fn unmatched_members_shadow_free_functions_without_blocking_other_names() {
        let rows = edges(vec![
            source(
                "Free.sol",
                "function inherited() pure {} function available() pure {}",
            ),
            source(
                "Contract.sol",
                r#"
                import "./Free.sol";
                function local() pure {}
                function ambiguous(uint x) pure {}
                contract Base { function inherited(uint n) internal {} }
                contract Child is Base {
                    function local(uint n) internal {}
                    function ambiguous(uint x) internal {}
                    function ambiguous(string memory x) internal {}
                    function run() public { local(); inherited(); ambiguous(1); available(); }
                }"#,
            ),
        ]);
        assert_eq!(rows, ["Child INHERITS Base", "Child.run CALLS available"]);
    }

    #[test]
    fn inherited_same_arity_overloads_require_a_unique_signature() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![source(
                    "Types.sol",
                    r#"
                function f(uint x) pure {}
                contract A {
                    function f(uint x) public {}
                    function g(uint x, string memory s) public virtual {}
                }
                contract B is A {
                    function f(string memory x) public {}
                    function g(uint256 renamed, string memory t) public override {}
                    function run() public { f(1); this.f("x"); g(2, "x"); super.f(1); }
                }
                library Extra {
                    function f(B b, uint x) internal {}
                    function f(B b) internal {}
                }
                contract Child is B {
                    using Extra for B;
                    function runChild(B b) public { b.f(1); super.f("x"); super.g(1, "x"); }
                    function extended(B b) public { b.f(); }
                }
            "#,
                )],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "B.run CALLS B.g",
                    "B.run CALLS A.f",
                    "Child.runChild CALLS B.g",
                    "Child.extended CALLS Extra.f",
                ]
            );
        }
    }

    #[test]
    fn user_defined_types_compare_by_declaration_across_imports() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "Child.sol",
                        r#"
                    import {Token as Asset} from "./Token.sol";
                    import {Token} from "./Other.sol";
                    import {Base} from "./Base.sol";
                    library Good { function save(Asset x) internal {} }
                    library Many { function all(Asset[ ] storage xs) internal {} }
                    using Many for Asset[];
                    library Wrong { function save(Token x) internal {} }
                    contract Child is Base {
                        using Good for Asset;
                        using Wrong for Token;
                        function f(Asset t) internal override {}
                        function g(Token t) internal {}
                        function run() internal { token.save(); f(token); g(token); }
                        function local(Token t) internal { t.save(); }
                        function list() internal { tokens.all(); }
                    }
                "#,
                    ),
                    source(
                        "Base.sol",
                        r#"
                    import {Token} from "./Token.sol";
                    contract Base {
                        Token token;
                        Token[] tokens;
                        function f(Token x) internal virtual {}
                        function g(Token x) internal {}
                    }
                "#,
                    ),
                    source("Token.sol", "interface Token {}"),
                    source("Other.sol", "interface Token {}"),
                ],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "Child.run CALLS Good.save",
                    "Child.run CALLS Child.f",
                    "Child.local CALLS Wrong.save",
                    "Child.list CALLS Many.all",
                ]
            );
        }
    }

    #[test]
    fn using_for_matches_struct_members_and_mapping_components_in_scope() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "App.sol",
                        r#"
                    import {Base, State} from "./Base.sol";
                    import {Token as Asset} from "./Api.sol";
                    import {Token} from "./Other.sol";
                    library Math { function twice(uint n) internal {} }
                    library Book {
                        function save(mapping(address => uint256) storage m) internal {}
                        function log(mapping(Asset => mapping(uint => Asset)) storage m) internal {}
                        function read(Asset x) internal {}
                    }
                    library Wrong {
                        function log(mapping(Token => mapping(uint => Asset)) storage m) internal {}
                        function read(Token x) internal {}
                    }
                    contract App is Base {
                        using Math for uint;
                        using Book for mapping(address => uint256);
                        using Book for mapping(Asset => mapping(uint => Asset));
                        using Book for Asset;
                        using Wrong for mapping(Token => mapping(uint => Asset));
                        using Wrong for Token;
                        function run(State storage local) internal {
                            state.x.twice();
                            local.x.twice();
                            state.token.read();
                            balances.save();
                            state.entries.log();
                            wrong.save();
                        }
                    }
                "#,
                    ),
                    source(
                        "Base.sol",
                        r#"
                    import {Token} from "./Api.sol";
                    struct State {
                        uint256 x;
                        Token token;
                        mapping(Token => mapping(uint256 => Token)) entries;
                    }
                    contract Base {
                        State internal state;
                        mapping(address user => uint balance) balances;
                        mapping(uint => address) wrong;
                    }
                "#,
                    ),
                    source("Api.sol", "interface Token {}"),
                    source("Other.sol", "interface Token {}"),
                ],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "App.run CALLS Math.twice",
                    "App.run CALLS Math.twice",
                    "App.run CALLS Book.read",
                    "App.run CALLS Book.save",
                    "App.run CALLS Book.log",
                ]
            );
        }
    }

    #[test]
    fn mapping_lookup_stops_at_the_nesting_limit() {
        for depth in [16, 17] {
            let ty = format!(
                "{}uint{}",
                "mapping(address => ".repeat(depth),
                ")".repeat(depth)
            );
            let code = format!(
                "library L {{ function save({ty} storage x) internal {{}} }}
                contract C {{
                    using L for {ty};
                    {ty} data;
                    function run() internal {{ data.save(); }}
                }}"
            );
            let rows = profile_edges(vec![source("Nested.sol", &code)], false);
            assert_eq!(
                rows.iter().any(|row| row == "C.run CALLS L.save"),
                depth == 16
            );
        }
    }

    #[test]
    fn missing_parameter_types_need_one_consistent_origin() {
        let rows = profile_edges(
            vec![source(
                "Unresolved.sol",
                r#"
            import {A as Conflict} from "one.sol";
            import {B as Conflict} from "two.sol";
            contract Base {
                function f(Unknown t) internal virtual {}
                function g(Conflict t) internal virtual {}
            }
            contract Child is Base {
                function f(Unknown x) internal override {}
                function g(Conflict x) internal override {}
                function run(Unknown x, Conflict y) internal { f(x); g(y); }
            }
        "#,
            )],
            false,
        );
        assert_eq!(rows, ["Child.run CALLS Child.f"]);
    }

    #[test]
    fn unresolved_override_parameters_require_matching_origins() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "Base.sol",
                        r#"
                    import {Token} from "vendor/Api.sol";
                    import {Request} from "first/Types.sol";
                    contract Base {
                        function save(Token t) internal virtual {}
                        function put(mapping(uint => Token) storage m) internal virtual {}
                        function invoke(function(uint) internal cb) internal virtual {}
                        function other(Request r) internal {}
                        function nested(mapping(uint => Request) storage m) internal {}
                        function different(function(string memory) internal cb) internal {}
                    }
                "#,
                    ),
                    source(
                        "Child.sol",
                        r#"
                    import {Base} from "./Base.sol";
                    import {Token} from "vendor/Api.sol";
                    import {Request} from "second/Types.sol";
                    contract Child is Base {
                        mapping(uint => Token) data;
                        mapping(uint => Request) requests;
                        function save(Token x) internal override {}
                        function put(mapping(uint => Token) storage x) internal override {}
                        function invoke(function(uint) internal fn) internal override {}
                        function other(Request x) internal {}
                        function nested(mapping(uint => Request) storage m) internal {}
                        function different(function(uint) internal cb) internal {}
                        function run(Token t, Request r, function(uint) internal cb) internal {
                            save(t); put(data); invoke(cb);
                            other(r); nested(requests); different(cb);
                        }
                    }
                "#,
                    ),
                ],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "Child.run CALLS Child.save",
                    "Child.run CALLS Child.put",
                    "Child.run CALLS Child.invoke",
                ]
            );
        }
    }

    #[test]
    fn same_arity_overrides_do_not_fall_back_to_ancestors() {
        let rows = edges(vec![source(
            "Overrides.sol",
            r#"
            contract A { function f(uint x) internal virtual {} }
            contract B is A {
                function f(uint x) internal override {}
                function f(string memory x) internal {}
                function run() public { f(1); }
                function base() public { super.f(1); }
            }
        "#,
        )]);
        assert!(
            !rows.iter().any(|r| r.starts_with("B.run CALLS ")),
            "{rows:?}"
        );
        assert!(rows.iter().any(|r| r == "B.base CALLS A.f"), "{rows:?}");
    }

    #[test]
    fn named_arguments_select_the_matching_event_and_function() {
        let rows = edges(vec![source(
            "Log.sol",
            r#"contract Log {
            event E(uint a, uint b);
            function save(uint a, uint b) internal {}
            function run() public { emit E({a: 1, b: 2}); save({b: 1, a: 2}); }
        }"#,
        )]);
        for edge in ["Log.run EMITS Log.E", "Log.run CALLS Log.save"] {
            assert!(rows.iter().any(|r| r == edge), "{rows:?}");
        }
    }
    #[test]
    fn overloaded_event_emission_uses_argument_count() {
        let rows = edges(vec![source("Log.sol", "contract Log { event E(); event E(uint indexed n); function zero() public { emit E(); } function one() public { emit E(1); } function two() public { emit E(1,2); } }")]);
        assert!(rows.iter().any(|r| r == "Log.zero EMITS Log.E"), "{rows:?}");
        assert!(rows.iter().any(|r| r == "Log.one EMITS Log.E"), "{rows:?}");
        assert!(!rows.iter().any(|r| r == "Log.two EMITS Log.E"), "{rows:?}");
    }

    #[test]
    fn missing_bases_block_inherited_targets_through_descendants() {
        for full in [false, true] {
            for reverse in [false, true] {
                let mut files = vec![
                    source(
                        "Known.sol",
                        r#"
                        contract Known {
                            function hit() public virtual {}
                            function compare(uint n) public {}
                            event Saved();
                            modifier allowed() { _; }
                        }
                    "#,
                    ),
                    source(
                        "Child.sol",
                        r#"
                        import "./Known.sol";
                        import {Missing} from "./Missing.sol";
                        function hit() {}
                        function helper() {}
                        contract Child is Known, Missing {
                            function own() public {}
                            function compare(string memory s) public {}
                            function ambiguous() public { compare(1); }
                            function run() public allowed {
                                super.hit(); hit(); this.hit(); emit Saved();
                            }
                            function localCall() public { own(); helper(); }
                            function explicitCall() public { Known.hit(); }
                        }
                        contract Reverse is Missing, Known {
                            function run() public { super.hit(); }
                        }
                        contract Gap is Missing {}
                        contract Complete is Known {
                            function run() public { super.hit(); }
                        }
                    "#,
                    ),
                    source(
                        "Leaf.sol",
                        r#"
                        import "./Child.sol";
                        contract Leaf is Child {
                            function runLeaf() public { super.hit(); hit(); }
                        }
                        contract Mixed is Known, Gap {
                            function run() public { super.hit(); }
                        }
                        library Extras { function hit(Child c) internal {} }
                        contract Consumer {
                            using Extras for Child;
                            function run(Child c) public { c.hit(); c.own(); }
                        }
                    "#,
                    ),
                ];
                if reverse {
                    files.reverse();
                }
                let mut rows = profile_edges(files, full);
                rows.sort();
                let mut expected = vec![
                    "Child.explicitCall CALLS Known.hit",
                    "Child.localCall CALLS Child.own",
                    "Child.localCall CALLS helper",
                    "Complete.run CALLS Known.hit",
                    "Consumer.run CALLS Child.own",
                ];
                if full {
                    expected.extend([
                        "Consumer USES_TYPE Extras",
                        "Child INHERITS Known",
                        "Reverse INHERITS Known",
                        "Complete INHERITS Known",
                        "Leaf INHERITS Child",
                        "Mixed INHERITS Known",
                        "Mixed INHERITS Gap",
                    ]);
                }
                expected.sort();
                assert_eq!(rows, expected, "full={full} reverse={reverse}");
            }
        }
    }

    #[test]
    fn inheritance_cycles_never_invent_an_inherited_target() {
        let actual = edges(vec![source(
            "Cycle.sol",
            r#"
            contract A is B { function a() internal { super.b(); } }
            contract B is A { function b() internal { a(); } }
        "#,
        )]);
        assert_eq!(actual, ["A INHERITS B", "B INHERITS A"]);
    }

    #[test]
    fn transitive_imports_respect_aliases_and_cycles() {
        let actual = edges(vec![
            source(
                "A.sol",
                "contract A { function ping() internal {} } contract Other {}",
            ),
            source("B.sol", r#"import "./A.sol"; import "./C.sol";"#),
            source(
                "C.sol",
                r#"import "./B.sol"; contract C is A { function run() external { ping(); } }"#,
            ),
            source("D.sol", r#"import {A as Local} from "./B.sol";"#),
            source(
                "E.sol",
                r#"import "./D.sol"; contract E is Local {} contract Hidden is Other {}"#,
            ),
        ]);
        assert_eq!(
            actual,
            ["C INHERITS A", "E INHERITS A", "C.run CALLS A.ping"]
        );
    }

    #[test]
    fn extension_overloads_filter_receivers_before_checking_uniqueness() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![source(
                    "Extensions.sol",
                    r#"
                    library A {
                        function f(uint256 n) internal {}
                        function wrong(address a) internal {}
                        function choose(address a) internal {}
                        function choose(uint n) internal {}
                        function clash(uint n, bool b) internal {}
                        function clash(uint n, uint i) internal {}
                        function hidden(uint n) private {}
                    }
                    library B {
                        function f(address a) internal {}
                        function choose(bool b) internal {}
                        function clash(uint n, address a) internal {}
                        function hidden(uint n) internal {}
                        function ambiguous(uint n) internal {}
                        function ambiguous(uint n, bool b) internal {}
                        function wide(uint n) internal {}
                        function narrow(uint8 n) internal {}
                    }
                    library C { function ambiguous(uint n) internal {} }
                    contract Client {
                        using A for uint;
                        using B for *;
                        using B for uint;
                        using C for uint;
                        function run(uint n, address a, uint8 small) internal {
                            n.f(); a.f(); n.wrong(); n.choose(); n.clash(1); n.hidden();
                            n.ambiguous(); n.ambiguous(true); small.wide(); n.narrow();
                        }
                    }
                    "#,
                )],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "Client.run CALLS A.f",
                    "Client.run CALLS B.f",
                    "Client.run CALLS A.choose",
                    "Client.run CALLS B.hidden",
                    "Client.run CALLS B.ambiguous",
                    "Client.run CALLS B.wide",
                ]
            );
        }
    }

    #[test]
    fn extension_parameters_use_library_scope_and_external_import_origins() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "Client.sol",
                        r#"
                        import {Token as Asset} from "vendor/Token.sol";
                        import {Good, Wrong} from "./Lib.sol";
                        import {Base} from "./Base.sol";
                        contract Derived is Base {}
                        contract Client {
                            using Good for *;
                            using Wrong for *;
                            function run(Asset t, Derived d) internal { t.save(); d.read(); }
                        }
                        "#,
                    ),
                    source(
                        "Lib.sol",
                        r#"
                        import {Token} from "vendor/Token.sol";
                        import {Token as Asset} from "unrelated/Token.sol";
                        import {Base as Parent} from "./Base.sol";
                        library Good {
                            function save(Token token) internal {}
                            function read(Parent p) internal {}
                        }
                        library Wrong {
                            function save(Asset token) internal {}
                            function read(Token token) internal {}
                        }
                        "#,
                    ),
                    source("Base.sol", "contract Base {}"),
                ],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                ["Client.run CALLS Good.save", "Client.run CALLS Good.read"]
            );
        }
    }

    #[test]
    fn array_extension_keys_ignore_trivia_but_preserve_shape() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![source(
                    "App.sol",
                    r#"
                    library L {
                        function save(uint[] storage xs) internal {}
                        function batch(uint256[2][] storage ys) internal {}
                        function sum(uint[1 + 2] storage zs) internal {}
                        function tick(uint[1 hours] storage ts) internal {}
                    }
                    contract App {
                        using L for uint[];
                        using L for uint[ 2 ] [ ];
                        using L for uint[1+2];
                        using L for uint[1 hours];
                        uint[ ] xs;
                        uint /* [ */ [2] [ /* items */ ] ys;
                        uint[ 1 /* plus */ + 2 ] zs;
                        uint[1 /* unit */ hours] ts;
                        uint[2 hours] later;
                        uint[][2] reversed;
                        uint[3][] longer;
                        uint[1 * 2] different;
                        function run() internal { xs.save(); ys.batch(); zs.sum(); ts.tick(); }
                        function invalid() internal { reversed.batch(); longer.batch(); different.sum(); later.tick(); }
                    }
                    "#,
                )],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "App.run CALLS L.save",
                    "App.run CALLS L.batch",
                    "App.run CALLS L.sum",
                    "App.run CALLS L.tick",
                ]
            );
        }
    }

    #[test]
    fn external_array_aliases_preserve_origins_and_dimensions() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![
                    source(
                        "App.sol",
                        r#"
                        import {Token as Asset} from "vendor/Token.sol";
                        import {Token as Other} from "elsewhere/Token.sol";
                        import {Coin} from "vendor/Token.sol";
                        import {Lib, Base} from "./Lib.sol";
                        contract App is Base {
                            using Lib for *;
                            mapping(uint => Asset[ ]) entries;
                            function update(Asset[ /* items */ ] memory xs) internal override {}
                            function run(Asset[] memory xs, Asset[ 2 ] [ ] memory ys) internal {
                                xs.save(); ys.batch(); entries.put(); update(xs);
                            }
                            function invalid(Other[] memory xs, Coin[] memory coins,
                                    Asset[2] memory fixedSize, Asset[][2] memory reversed,
                                    Asset[3][] memory longer) internal {
                                xs.save(); coins.save(); fixedSize.save(); reversed.batch(); longer.batch();
                            }
                        }
                        contract Explicit {
                            using Lib for Asset[ /* items */ ];
                            function run(Asset[ ] memory xs) internal { xs.save(); }
                        }
                        "#,
                    ),
                    source(
                        "Lib.sol",
                        r#"
                        import {Token} from "vendor/Token.sol";
                        library Lib {
                            function save(Token[] memory xs) internal {}
                            function batch(Token[2][] memory xs) internal {}
                            function put(mapping(uint256 => Token[]) storage entries) internal {}
                        }
                        contract Base {
                            function update(Token[] memory xs) internal virtual {}
                        }
                        "#,
                    ),
                ],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "App.run CALLS Lib.save",
                    "App.run CALLS Lib.batch",
                    "App.run CALLS Lib.put",
                    "App.run CALLS App.update",
                    "Explicit.run CALLS Lib.save",
                ]
            );
        }
    }

    #[test]
    fn wildcard_extensions_distinguish_direct_and_nested_external_receivers() {
        for full in [false, true] {
            let rows = profile_edges(
                vec![source(
                    "Client.sol",
                    r#"
                import {Token as Asset} from "vendor/Token.sol";
                library Lib {
                    function save(Asset token) internal {}
                    function twice(uint n) internal {}
                }
                struct State { Asset token; uint count; }
                contract Client {
                    using Lib for *;
                    Asset token;
                    State state;
                    function field() internal { token.save(); }
                    function param(Asset x) internal { x.save(); }
                    function local() internal { Asset x = token; x.save(); }
                    function nested() internal { state.token.save(); }
                    function known() internal { state.count.twice(); }
                }
            "#,
                )],
                full,
            );
            let calls: Vec<_> = rows
                .iter()
                .map(String::as_str)
                .filter(|edge| edge.contains(" CALLS "))
                .collect();
            assert_eq!(
                calls,
                [
                    "Client.field CALLS Lib.save",
                    "Client.param CALLS Lib.save",
                    "Client.local CALLS Lib.save",
                    "Client.known CALLS Lib.twice",
                ]
            );
        }
    }

    #[test]
    fn file_and_contract_extensions_respect_scope_and_type_aliases() {
        let actual = edges(vec![
            source(
                "Functions.sol",
                r#"
                library L { function twice(uint x) internal pure returns (uint){ return 2*x; } }
                library M {
                    function work(int x) internal pure {}
                    function flag(bool b) internal pure {}
                }
                using L for uint256;
                using M for int;
                function free(uint x) pure { x.twice(); }
                contract Client {
                    function run(uint x, int256 y) public pure { x.twice(); y.work(); }
                }
                contract Wildcard {
                    using M for *;
                    function check(int y, bool b) public pure { y.work(); b.flag(); }
                }
            "#,
            ),
            source(
                "Other.sol",
                r#"import "./Functions.sol"; function outside(uint x) pure { x.twice(); }"#,
            ),
        ]);
        assert_eq!(
            actual,
            [
                "Functions.sol USES_TYPE L",
                "Functions.sol USES_TYPE M",
                "Wildcard USES_TYPE M",
                "free CALLS L.twice",
                "Client.run CALLS L.twice",
                "Client.run CALLS M.work",
                "Wildcard.check CALLS M.work",
                "Wildcard.check CALLS M.flag",
            ]
        );
    }

    #[test]
    fn recovery_does_not_hide_invalid_syntax() {
        for src in [
            "using L for ;",
            "using L for uint; contract Broken { function f(",
            "using L for uint; nonsense;",
        ] {
            let parsed = crate::parse(&source("Bad.sol", src));
            assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        }
    }

    #[test]
    fn malformed_contract_reports_a_parse_failure() {
        let parsed = crate::parse(&source("broken.sol", "contract Missing { function f("));
        assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(parsed.failures[0].file_path, "broken.sol");
    }
}
