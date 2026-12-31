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
                    if target.is_none() && crate::next::selected("Solidity") {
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
