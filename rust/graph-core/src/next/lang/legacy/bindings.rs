use super::*;

// Keep collisions ambiguous. An unrelated same-named program, module or
// copybook must never win simply because its file sorts first.
type Unique<T> = HashMap<String, Option<T>>;
fn add<T>(map: &mut Unique<T>, name: &str, target: T) {
    map.entry(name.to_ascii_lowercase())
        .and_modify(|v| *v = None)
        .or_insert(Some(target));
}
type Members<'a> = HashMap<(&'a str, Option<usize>), Unique<&'a Symbol>>;

#[derive(Clone, Copy)]
struct Module<'a> {
    symbol: &'a Symbol,
    refs: &'a References,
    owner: usize,
}

impl Module<'_> {
    fn exports(self, name: &str) -> bool {
        let Some(access) = self.refs.access.get(&self.owner) else {
            return true;
        };
        access
            .public_names
            .get(name)
            .copied()
            .unwrap_or(!access.private)
    }
}

pub fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut copies = Unique::new();
    let mut programs = Unique::new();
    let mut modules = Unique::new();
    let mut members = Members::new();
    let sources = inv
        .files
        .iter()
        .filter_map(|f| Some((f, f.legacy.as_deref()?)));
    for (f, refs) in sources.clone() {
        for (i, s) in f.symbols.iter().take(refs.parents.len()).enumerate() {
            match (f.language.as_str(), s.kind.as_str()) {
                ("COBOL", "copybook") => add(&mut copies, &s.qualified_name, f),
                ("COBOL", "program") => add(&mut programs, &s.name, s),
                ("COBOL", "section" | "paragraph") => {
                    let root = ancestors(refs, i).last().unwrap_or(i);
                    let scope = members.entry((&f.symbols[root].id, None)).or_default();
                    add(scope, &s.name, s);
                    // A paragraph name can be ambiguous at program level
                    // while unique within its section (PERFORM p OF s).
                    if let Some(parent) = refs.parents[i].map(|p| &f.symbols[p.symbol]) {
                        if parent.kind == "section" {
                            add(scope, &format!("{}.{}", parent.name, s.name), s);
                        }
                    }
                }
                ("Fortran", "module" | "submodule") => {
                    let module = Module {
                        symbol: s,
                        refs,
                        owner: i,
                    };
                    if let Some(host) = refs.hosts.get(&i) {
                        // A descendant names its parent as ancestor:parent.
                        // Never expose a submodule as a standalone USE target.
                        let ancestor = host.split_once(':').map_or(host.as_str(), |(a, _)| a);
                        add(&mut modules, &format!("{ancestor}:{}", s.name), module);
                    } else {
                        add(&mut modules, &s.name, module);
                    }
                }
                ("Fortran", "subroutine" | "function" | "interface" | "type") => {
                    // A type constructor occupies the name but is not a
                    // procedure. A same-named generic interface still takes
                    // precedence over the type or one of its specifics.
                    // An unnamed interface declares external procedures
                    // in the containing scope. An abstract interface only
                    // describes a signature and cannot be called.
                    let mut parent = refs.parents[i];
                    if let Some(scope) = parent {
                        let p = &f.symbols[scope.symbol];
                        if p.kind == "interface"
                            && p.signature.trim().eq_ignore_ascii_case("interface")
                        {
                            parent = refs.parents[scope.symbol];
                        }
                    }
                    let container =
                        parent.map_or(("", None), |p| (f.symbols[p.symbol].id.as_str(), p.block));
                    let scope = members.entry(container).or_default();
                    let name = s.name.to_ascii_lowercase();
                    if s.kind == "interface" {
                        scope.insert(name, Some(s));
                    } else if !scope
                        .get(&name)
                        .is_some_and(|slot| slot.is_some_and(|v| v.kind == "interface"))
                    {
                        add(scope, &name, s);
                    }
                }
                _ => {}
            }
        }
    }
    for (f, refs) in sources {
        for (line, name) in &refs.copies {
            let key = name.to_ascii_lowercase();
            let file = copies
                .get(key.strip_suffix(".cpy").unwrap_or(&key))
                .copied()
                .flatten();
            emit(import(
                f,
                *line,
                name,
                file.map(|t| (t.id.as_str(), "file")),
            ));
        }
        for u in &refs.uses {
            let module = modules.get(&u.module).copied().flatten();
            emit(import(
                f,
                u.line,
                &u.module,
                module.map(|m| (m.symbol.id.as_str(), "symbol")),
            ));
        }
        for call in &refs.calls {
            let owner = call.scope.symbol;
            let from = &f.symbols[owner];
            let target = match call.kind {
                "program" => programs.get(&call.name).copied().flatten(),
                "perform" | "io_handler" => {
                    let root = ancestors(refs, owner).last().unwrap_or(owner);
                    let Some(scope) = members.get(&(f.symbols[root].id.as_str(), None)) else {
                        continue;
                    };
                    // Explicit OF/IN qualifiers are already part of the
                    // lookup key. Bare names prefer their enclosing section,
                    // even when the program-wide name is ambiguous.
                    let local = if call.kind == "io_handler" || call.name.contains('.') {
                        None
                    } else {
                        ancestors(refs, owner)
                            .map(|i| &f.symbols[i])
                            .find(|s| s.kind == "section")
                            .and_then(|s| {
                                scope.get(&format!("{}.{}", s.name.to_ascii_lowercase(), call.name))
                            })
                    };
                    local.or_else(|| scope.get(&call.name)).copied().flatten()
                }
                _ => procedure(f, refs, call, &modules, &members),
            };
            let Some(to) = target else { continue };
            let (scope, resolution) = if from.file_path == to.file_path {
                ("file", "exact")
            } else if to.container_id.is_empty() {
                ("module", "package")
            } else {
                ("module", "import_resolved")
            };
            let reason = match call.kind {
                "program" => "COBOL literal CALL matched PROGRAM-ID",
                "io_handler" => "COBOL OPEN can invoke the file's USE AFTER error section",
                "perform" => "COBOL PERFORM matched a procedure in this program",
                _ => "Fortran procedure resolved by scope, USE binding or external name",
            };
            let mut edge = crate::edges::resolved_call(from, to, 0.95, reason, scope, resolution);
            edge.evidence.push(Evidence::new(
                "call_site",
                &f.path,
                call.line,
                call.line,
                &call.name,
            ));
            emit(edge);
        }
    }
}

fn ancestors(refs: &References, owner: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(Some(owner), |&i| refs.parents[i].map(|p| p.symbol))
}

fn procedure<'a>(
    f: &File,
    refs: &References,
    call: &Call,
    modules: &Unique<Module<'a>>,
    members: &Members<'a>,
) -> Option<&'a Symbol> {
    let callable = |target: &&Symbol| target.kind == call.kind || target.kind == "interface";
    let external = |name: &str| members.get(&("", None))?.get(name).copied().flatten();
    // An occupied slot without a target blocks fallback just like an
    // ambiguous member. Apply this to both lexical and imported names.
    let binding = |refs: &References, scope: Scope, id: &str, name: &str| match refs
        .names
        .get(&scope)
        .and_then(|names| names.bindings.get(name))
    {
        Some(
            Binding::Array
            | Binding::Intrinsic
            | Binding::Dummy
            | Binding::ProcedurePointer
            | Binding::StatementFunction,
        ) => Some(None),
        Some(Binding::External) => Some(external(name)),
        None => members.get(&(id, scope.block))?.get(name).copied(),
    };
    let mut lexical = std::iter::successors(Some(call.scope), |s| match s.block {
        Some(block) => Some(refs.block_parents[block]),
        None => refs.parents[s.symbol],
    })
    .map(|s| (refs, s, f.symbols[s.symbol].id.as_str()));
    let mut scope = lexical.next()?;
    let mut hosts = HashSet::new();
    loop {
        let (refs, i, id) = scope;
        if let Some(local) = binding(refs, i, id, &call.name) {
            return local.filter(callable);
        }
        // Follow USE-associated public names through any number of modules.
        // Track (module, name) pairs so cycles and diamond imports terminate
        // without hiding distinct names for the same module.
        let mut pending = vec![(refs, i, call.name.as_str())];
        let mut visited = HashSet::new();
        let mut found: Option<&Symbol> = None;
        let mut explicit = false;
        while let Some((scope, owner, local)) = pending.pop() {
            let Some(names) = scope.names.get(&owner) else {
                continue;
            };
            for &index in &names.uses {
                let u = &scope.uses[index];
                let name = match u.names.get(local) {
                    Some(remote) => {
                        explicit = true;
                        remote.as_str()
                    }
                    None if u.only || u.names.values().any(|n| n == local) => continue,
                    None => local,
                };
                let Some(module) = modules.get(&u.module) else {
                    continue;
                };
                let module = (*module)?;
                let id = module.symbol.id.as_str();
                if !module.exports(name) || !visited.insert((id, name)) {
                    continue;
                }
                if let Some(target) = binding(module.refs, Scope::unit(module.owner), id, name) {
                    let target = target.filter(callable)?;
                    if found.is_some_and(|s| s.id != target.id) {
                        return None;
                    }
                    found = Some(target);
                } else {
                    pending.push((module.refs, Scope::unit(module.owner), name));
                }
            }
        }
        if found.is_some() || explicit {
            return found;
        }
        if let Some(parent) = lexical.next() {
            scope = parent;
        } else if let Some(name) = refs.hosts.get(&i.symbol) {
            // Host association includes private names and the host's USE
            // bindings. Do not guess past ambiguous, missing or cyclic hosts.
            if !hosts.insert(name) {
                return None;
            }
            let host = (*modules.get(name)?)?;
            scope = (host.refs, Scope::unit(host.owner), host.symbol.id.as_str());
        } else {
            break;
        }
    }
    // Explicit declarations, host and USE associations precede this
    // implicit lookup. CALL and function references have separate sets.
    if intrinsic(call) {
        return None;
    }
    external(&call.name).filter(callable)
}

// Fortran 2023 §15.5.5.4 and tables 16.1–16.3. Include the specific
// names still used in fixed-form sources but no vendor extensions.
fn intrinsic(call: &Call) -> bool {
    use std::sync::LazyLock;

    static FUNCTIONS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        "abs achar acos acosd acosh acospi adjustl adjustr aimag aint all allocated alog
         alog10 amax0 amax1 amin0 amin1 amod anint any asin asind asinh asinpi associated
         atan atan2 atan2d atan2pi atand atanh atanpi bessel_j0 bessel_j1 bessel_jn
         bessel_y0 bessel_y1 bessel_yn bge bgt bit_size ble blt btest cabs ccos ceiling
         cexp char clog cmplx command_argument_count conjg cos cosd cosh coshape cospi
         count cshift csin csqrt dabs dacos dasin datan datan2 dble dcos dcosh ddim
         dexp digits dim dint dlog dlog10 dmax1 dmin1 dmod dnint dot_product dprod
         dshiftl dshiftr dsign dsin dsinh dsqrt dtan dtanh eoshift epsilon erf erfc
         erfc_scaled exp exponent extends_type_of failed_images findloc float floor
         fraction gamma get_team huge hypot iabs iachar iall iand iany ibclr ibits ibset
         ichar idim idint idnint ieor ifix image_index image_status index int ior iparity
         is_contiguous is_iostat_end is_iostat_eor ishft ishftc isign kind lbound lcobound
         leadz len len_trim lge lgt lle llt log log10 log_gamma logical maskl maskr matmul
         max max0 max1 maxexponent maxloc maxval merge merge_bits min min0 min1 minexponent
         minloc minval mod modulo nearest new_line next nint norm2 not null num_images
         out_of_range pack parity popcnt poppar precision present previous product radix
         range rank real reduce repeat reshape rrspacing same_type_as scale scan
         selected_char_kind selected_int_kind selected_logical_kind selected_real_kind
         set_exponent shape shifta shiftl shiftr sign sin sind sinh sinpi size sngl spacing
         spread sqrt stopped_images storage_size sum tan tand tanh tanpi team_number
         this_image tiny trailz transfer transpose trim ubound ucobound unpack verify"
            .split_ascii_whitespace()
            .collect()
    });
    static SUBROUTINES: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        "atomic_add atomic_and atomic_cas atomic_define atomic_fetch_add atomic_fetch_and
         atomic_fetch_or atomic_fetch_xor atomic_or atomic_ref atomic_xor co_broadcast
         co_max co_min co_reduce co_sum cpu_time date_and_time event_query execute_command_line
         get_command get_command_argument get_environment_variable move_alloc mvbits
         random_init random_number random_seed split system_clock tokenize"
            .split_ascii_whitespace()
            .collect()
    });
    match call.kind {
        "function" => FUNCTIONS.contains(call.name.as_str()),
        "subroutine" => SUBROUTINES.contains(call.name.as_str()),
        _ => false,
    }
}

fn import(f: &File, line: usize, name: &str, target: Option<(&str, &str)>) -> Relation {
    let (to_id, kind, resolution, scope) = match target {
        Some((id, kind)) => (id.to_owned(), kind, "import_resolved", "module"),
        None => (
            format!("external:import:{name}"),
            "external",
            "name_only",
            "external",
        ),
    };
    Relation {
        record_type: "relation",
        from_id: f.id.clone(),
        to_id,
        kind: "IMPORTS".into(),
        confidence: if target.is_some() { 1.0 } else { 0.8 },
        reason: if f.language == "COBOL" {
            "COBOL COPY statement"
        } else {
            "Fortran USE statement"
        }
        .into(),
        relation_scope: scope.into(),
        resolution: resolution.into(),
        target_kind: kind.into(),
        provenance: "EXTRACTED".into(),
        evidence: vec![Evidence::new("import", &f.path, line, line, name)],
        ..Default::default()
    }
}
