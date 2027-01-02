//! Apex uses a shared, case-insensitive namespace without import statements.
//! Resolve explicit receivers, members of the current class and enclosing
//! static members. A unique name elsewhere is not evidence of a call.
use super::*;
use crate::syntax::apex::{arity, declaration_end, parameter_types, tokens, type_start, Token};

struct Method<'a> {
    symbol: &'a Symbol,
    parameters: Vec<String>,
    private: bool,
    is_static: bool,
}

enum MemberAccess {
    Direct,
    Super,
    Static,
}

enum CallForm {
    Bare,
    Static,
    Qualified,
    Super,
}

impl<'a> Method<'a> {
    fn new(symbol: &'a Symbol) -> Option<Self> {
        let t = tokens(&symbol.signature).ok()?;
        let close = t.last().filter(|v| v.is(")"))?;
        let mut parameters = parameter_types(&t, close.pair);
        for ty in &mut parameters {
            ty.make_ascii_lowercase();
        }
        Some(Self {
            symbol,
            parameters,
            private: t[..close.pair].iter().any(|v| v.is("private")),
            is_static: t[..close.pair].iter().any(|v| v.is("static")),
        })
    }
}

// A declaration can start at a statement boundary, in the method's
// parameter list or in a for/catch header. Recover the start of the type
// before testing that boundary so expressions such as (a > b) never bind b.
fn binding<'a>(t: &[Token<'a>], name: usize, body: usize) -> Option<&'a str> {
    if !t
        .get(name + 1)
        .is_some_and(|v| matches!(v.text, "=" | ";" | "," | ")" | ":"))
    {
        return None;
    }
    let mut first = name.checked_sub(1)?;
    let ty = t[first];
    while t[first].is("]") && t[first].pair + 1 == first {
        first = first.checked_sub(2)?;
    }
    if t[first].is(">") {
        let mut depth = 1;
        while depth > 0 {
            first = first.checked_sub(1)?;
            match t[first].text {
                ">" => depth += 1,
                "<" => depth -= 1,
                "." | "," | "[" | "]" => {}
                _ if t[first].ident() => {}
                _ => return None,
            }
        }
        first = first.checked_sub(1)?;
    }
    if !t[first].ident() {
        return None;
    }
    first = type_start(t, first);
    // A bare assignment after else/do and a DML operand can also follow
    // a statement boundary. These introducers are never type names.
    if [
        "else",
        "do",
        "return",
        "throw",
        "new",
        "insert",
        "update",
        "delete",
        "upsert",
        "undelete",
        "merge",
        "instanceof",
        "switch",
        "when",
        "break",
        "continue",
    ]
    .iter()
    .any(|word| t[first].is(word))
    {
        return None;
    }
    if first > 0 && t[first - 1].is("final") {
        first -= 1;
    }
    let prev = t[first.checked_sub(1)?];
    let allowed = if name < body {
        t[body - 1].is(")") && t[body - 1].pair < first && matches!(prev.text, "(" | ",")
    } else {
        matches!(prev.text, "{" | "}" | ";")
            || (prev.is("(") && first >= 2 && (t[first - 2].is("for") || t[first - 2].is("catch")))
    };
    // A collection still shadows an enclosing class or field.
    allowed.then_some(if ty.ident() { ty.text } else { "" })
}

// Only "when Type name {" introduces a receiver. A single enum label,
// a comma-separated list of labels and "when else" introduce none.
fn when_pattern(t: &[Token<'_>], open: usize) -> Option<usize> {
    let last = open.checked_sub(2)?;
    if !t[last].ident() || !t[last + 1].ident() {
        return None;
    }
    let keyword = type_start(t, last).checked_sub(1)?;
    t[keyword].is("when").then_some(last + 1)
}

// Match each else with the closest unfinished if inside this body. Walk
// control headers iteratively and remember nested loop boundaries so a
// chain of unbraced loops does not rescan its entire tail at every level.
fn statement_end(t: &[Token<'_>], mut i: usize, nested: &mut HashMap<usize, usize>) -> usize {
    if let Some(close) = nested.remove(&i) {
        return close;
    }
    let mut headers = Vec::new();
    'statement: while i < t.len() {
        let v = t[i];
        if (v.is("if") || v.is("for") || v.is("while")) && t.get(i + 1).is_some_and(|v| v.is("(")) {
            headers.push(i);
            i = t[i + 1].pair + 1;
            continue;
        }
        if v.is("do") {
            headers.push(i);
            i += 1;
            continue;
        }
        let mut close = if v.is("{") {
            v.pair
        } else if v.is("switch") || v.is("try") {
            // These statements end at a block, with optional handlers.
            loop {
                let (open, _) = declaration_end(t, i + 1);
                if !t.get(open).is_some_and(|v| v.is("{")) {
                    return open;
                }
                let close = t[open].pair;
                i = close + 1;
                if !v.is("try") || !t.get(i).is_some_and(|v| v.is("catch") || v.is("finally")) {
                    break close;
                }
            }
        } else {
            // Jump over argument lists, indexing and collection literals.
            while i < t.len() && !matches!(t[i].text, ";" | "}") {
                i = i.max(t[i].pair) + 1;
            }
            i
        };
        while let Some(h) = headers.pop() {
            if t[h].is("if") && t.get(close + 1).is_some_and(|v| v.is("else")) {
                i = close + 2;
                continue 'statement;
            }
            if t[h].is("for") {
                nested.insert(t[h + 1].pair + 1, close);
            } else if t[h].is("do")
                && t.get(close + 1).is_some_and(|v| v.is("while"))
                && t.get(close + 2).is_some_and(|v| v.is("("))
            {
                close = t[close + 2].pair + 1;
            }
        }
        return close;
    }
    t.len()
}

// Skip paired annotation arguments, which can contain '='. In a field
// signature the declared name directly precedes the initializer or the end.
fn initializer(t: &[Token<'_>], mut i: usize, end: usize) -> Option<usize> {
    while i < end {
        if t[i].is("=") {
            return Some(i);
        }
        i = i.max(t[i].pair) + 1;
    }
    None
}

// Apex type lookup is case-insensitive, but evidence and emitted symbols
// retain their source spelling. Ambiguous declarations shadow outer scopes.
#[derive(Default)]
pub(super) struct Types<'a>(HashMap<String, Option<&'a Symbol>>);

impl<'a> Types<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let mut types = Self::default();
        for s in inv
            .files
            .iter()
            .filter(|f| f.language == "Apex")
            .flat_map(|f| &f.symbols)
            .filter(|s| is_type(s))
        {
            types.insert(s);
        }
        types
    }

    fn insert(&mut self, s: &'a Symbol) {
        self.0
            .entry(s.qualified_name.to_ascii_lowercase())
            .and_modify(|v| *v = None)
            .or_insert(Some(s));
    }

    pub(super) fn find(&self, mut owner: &str, name: &str) -> Option<&'a Symbol> {
        if !name.contains('.') {
            while !owner.is_empty() {
                let key = format!("{owner}.{name}").to_ascii_lowercase();
                if let Some(found) = self.0.get(&key) {
                    return *found;
                }
                owner = owner.rsplit_once('.').map_or("", |p| p.0);
            }
        }
        self.0.get(&name.to_ascii_lowercase()).copied().flatten()
    }
}

// Share qualified-name and generic handling between the method hierarchy
// and the full profile's inheritance edges.
fn supertypes(header: &[Token], mut visit: impl FnMut(&str, Token)) {
    let mut relation = "";
    let mut angles = 0;
    let mut next = false;
    let mut i = 0;
    while i < header.len() {
        let mut v = header[i];
        i += 1;
        if v.is("extends") || v.is("implements") {
            relation = if v.is("extends") {
                "EXTENDS"
            } else {
                "IMPLEMENTS"
            };
            next = true;
        } else if v.is("<") && !relation.is_empty() {
            angles += 1;
        } else if v.is(">") && angles > 0 {
            angles -= 1;
        } else if v.is(",") && angles == 0 && !relation.is_empty() {
            next = true;
        } else if next && v.ident() {
            let mut qualified = v.text.to_owned();
            while i + 1 < header.len() && header[i].is(".") && header[i + 1].ident() {
                qualified.push('.');
                qualified.push_str(header[i + 1].text);
                i += 2;
            }
            v.text = &qualified;
            visit(relation, v);
            next = false;
        }
    }
}

pub(super) struct Index<'a> {
    full: bool,
    types: Types<'a>,
    members: HashMap<String, Option<&'a Symbol>>,
    parents: HashMap<&'a str, Vec<&'a str>>,
    methods: HashMap<(String, usize), Vec<Method<'a>>>,
}

impl<'a> Index<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        let mut types = Types::default();
        let mut members = HashMap::new();
        let mut methods = HashMap::new();
        for s in inv
            .files
            .iter()
            .filter(|f| f.language == "Apex")
            .flat_map(|f| &f.symbols)
        {
            if is_type(s) {
                types.insert(s);
                continue;
            }
            let name = s.qualified_name.to_ascii_lowercase();
            if s.kind == "method" {
                if let Some(method) = Method::new(s) {
                    methods
                        .entry((name, method.parameters.len()))
                        .or_insert_with(Vec::new)
                        .push(method);
                }
                continue;
            }
            // A nested type and a field can share a case-folded spelling.
            if !matches!(s.kind.as_str(), "field" | "property") {
                continue;
            }
            members
                .entry(name)
                .and_modify(|v| *v = None)
                .or_insert(Some(s));
        }
        // Resolve class and interface parents after indexing all declarations.
        // Calls need the hierarchy even in the fast profile.
        let mut parents = HashMap::new();
        for s in types
            .0
            .values()
            .flatten()
            .filter(|s| matches!(s.kind.as_str(), "class" | "interface"))
        {
            let Ok(header) = tokens(&s.signature) else {
                continue;
            };
            let owner = s.qualified_name.rsplit_once('.').map_or("", |p| p.0);
            supertypes(&header, |relation, v| {
                if relation == "EXTENDS" {
                    if let Some(parent) = types.find(owner, v.text) {
                        parents
                            .entry(s.qualified_name.as_str())
                            .or_insert_with(Vec::new)
                            .push(parent.qualified_name.as_str());
                    }
                }
            });
        }
        Self {
            methods,
            parents,
            types,
            members,
            full: inv.full,
        }
    }

    pub fn resolve(&self, file: &File, emit: &mut dyn FnMut(Relation)) {
        let text = String::from_utf8_lossy(&file.content);
        let Ok(t) = tokens(&text) else { return };
        for from in &file.symbols {
            let start = t.partition_point(|v| v.start < from.source_start_byte);
            let end = t.partition_point(|v| v.start < from.source_end_byte);
            let body = if from.kind == "field" {
                let Some(i) = initializer(&t, start, end) else {
                    continue;
                };
                i
            } else if let Some(open) = (start..end).find(|&i| t[i].is("{")) {
                open
            } else {
                continue;
            };
            let mut edges = Vec::<Relation>::new();
            let mut seen = HashMap::new();
            let mut add = |kind: &str, to: Option<&Symbol>, token: Token| {
                let mut r = match to {
                    Some(s) => resolved_call(
                        from,
                        s,
                        0.95,
                        "resolved Apex declaration",
                        if s.file_path == from.file_path {
                            "file"
                        } else {
                            "module"
                        },
                        if s.file_path == from.file_path {
                            "exact"
                        } else {
                            "package"
                        },
                    ),
                    None => Relation {
                        record_type: "relation",
                        from_id: from.id.clone(),
                        to_id: format!("external:type:{}", token.text),
                        confidence: 0.9,
                        reason: "Apex type reference".into(),
                        relation_scope: "external".into(),
                        resolution: "name_only".into(),
                        target_kind: "external".into(),
                        provenance: "EXTRACTED".into(),
                        ..Default::default()
                    },
                };
                r.kind = kind.into();
                let index = *seen
                    .entry((r.kind.clone(), r.to_id.clone()))
                    .or_insert_with(|| {
                        edges.push(r);
                        edges.len() - 1
                    });
                append_evidence(
                    &mut edges[index],
                    Evidence::new("identifier", &file.path, token.line, token.line, token.text),
                );
            };
            let header = &t[start..body];
            match from.kind.as_str() {
                "class" | "interface" if self.full => {
                    // The header belongs to the enclosing declaration's scope.
                    let owner = from.qualified_name.rsplit_once('.').map_or("", |p| p.0);
                    supertypes(header, |relation, v| {
                        let to = self.types.find(owner, v.text);
                        add(relation, to, v);
                        if relation == "EXTENDS" {
                            add("INHERITS", to, v);
                        }
                    });
                }
                "field" => self.calls(from, &t, body + 1, body, end, &mut add),
                "trigger" | "constructor" | "method" | "property" => {
                    if self.full && from.kind == "trigger" {
                        if let Some(pair) = header.windows(2).find(|w| w[0].is("on")) {
                            // Salesforce objects live outside the Apex class namespace.
                            add("USES_TYPE", None, pair[1]);
                        }
                    }
                    self.calls(from, &t, start, body, end, &mut add);
                }
                _ => {}
            }
            if from.kind == "class" {
                // Initializer blocks have no declaration of their own. Keep
                // their calls on the class and skip bodies owned by members.
                let mut i = body + 1;
                while i < t[body].pair {
                    let (open, _) = declaration_end(&t[..end], i);
                    if open >= end {
                        break;
                    }
                    if t[open].is("{") && (open == i || (open == i + 1 && t[i].is("static"))) {
                        self.calls(from, &t, open, open, t[open].pair + 1, &mut add);
                    }
                    i = open.max(t[open].pair) + 1;
                }
            }
            edges.into_iter().for_each(&mut *emit);
        }
    }

    fn calls<'src>(
        &self,
        from: &Symbol,
        t: &[Token<'src>],
        start: usize,
        body: usize,
        end: usize,
        mut add: impl FnMut(&str, Option<&'a Symbol>, Token<'src>),
    ) {
        let owner = if from.kind == "class" {
            from.qualified_name.as_str()
        } else {
            from.qualified_name.rsplit_once('.').map_or("", |p| p.0)
        };
        // Parameters and locals are scoped to their enclosing braces. Undo
        // bindings on exit instead of copying a scope per nested block.
        let mut bindings = HashMap::new();
        let mut changes = Vec::new();
        let mut scopes = Vec::new();
        let mut nested_ends = HashMap::new();
        let mut declarators = HashMap::new();
        let mut local_end = 0;
        let mut i = start;
        while i < end {
            let v = t[i];
            i += 1;
            if v.is("[") && t.get(i).is_some_and(|v| v.is("select") || v.is("find")) {
                i = v.pair + 1;
                continue;
            }
            // The for/catch binding precedes its block. Save the scope
            // before reading the header, also for a single-statement loop.
            if (v.is("for") || v.is("catch")) && i < end && t[i].is("(") {
                let stmt = t[i].pair.saturating_add(1);
                if stmt < end {
                    let close = statement_end(&t[..end], stmt, &mut nested_ends);
                    scopes.push((close, changes.len()));
                }
            } else if v.is("{") {
                scopes.push((v.pair, changes.len()));
                // Save the enclosing bindings before installing names implicit
                // in this block. Even an unknown type hides the outer receiver.
                let implicit = if from.kind == "property" && scopes.len() == 2 && t[i - 2].is("set")
                {
                    Some((
                        "value",
                        self.member_type(owner, &from.name, MemberAccess::Direct)
                            .unwrap_or(""),
                    ))
                } else {
                    when_pattern(t, i - 1)
                        .map(|name| (t[name].text, self.type_at(owner, t, name - 1)))
                };
                if let Some((name, ty)) = implicit {
                    let key = name.to_ascii_lowercase();
                    let prev = bindings.insert(key.clone(), ty);
                    changes.push((key, prev));
                }
            }
            while scopes.last().is_some_and(|&(close, _)| close < i) {
                let Some((_, base)) = scopes.pop() else { break };
                for (name, prev) in changes.drain(base..).rev() {
                    if let Some(ty) = prev {
                        bindings.insert(name, ty);
                    } else {
                        bindings.remove(&name);
                    }
                }
            }
            if !v.ident() || i >= end {
                continue;
            }
            // Install each local at its own declaration. Earlier initializers
            // still see outer bindings, and calls in every initializer are scanned.
            let declared = declarators.remove(&(i - 1)).or_else(|| {
                if i <= local_end || from.kind == "field" {
                    return None;
                }
                let ty = binding(t, i - 1, body)?;
                let ty = if ty.is_empty() {
                    ty
                } else {
                    self.type_at(owner, t, i - 2)
                };
                if i > body && matches!(t[i].text, "=" | ",") {
                    let (stop, commas) = declaration_end(&t[..end], i);
                    if stop < end && t[stop].is(";") {
                        local_end = stop;
                        for comma in commas {
                            declarators.insert(comma + 1, ty);
                        }
                    }
                }
                Some(ty)
            });
            if let Some(ty) = declared {
                let name = v.text.to_ascii_lowercase();
                let prev = bindings.insert(name.clone(), ty);
                changes.push((name, prev));
            }
            if i <= body || !t[i].is("(") {
                continue;
            }
            if let Some(name) = self.constructed_type(owner, t, i) {
                if let Some(to) = self.types.find("", name) {
                    add("CONSTRUCTS", Some(to), v);
                }
                continue;
            }
            let mut receiver = owner;
            let mut form = CallForm::Bare;
            if t[i - 2].is(".") {
                form = CallForm::Qualified;
                let mut j = i - 3;
                if t[j].is("?") {
                    j -= 1;
                }
                let obj = t[j];
                if obj.is(")") {
                    let Some(ty) = self.constructed_type(owner, t, obj.pair) else {
                        continue;
                    };
                    receiver = ty;
                } else if j > 0 && t[j - 1].is(".") {
                    // A qualified member is never a standalone type. Only
                    // accept this, super or an unshadowed type qualifier.
                    if j < 2 || j >= 3 && t[j - 3].is(".") {
                        continue;
                    }
                    let qualifier = t[j - 2];
                    let (class, access) = if qualifier.is("this") {
                        (owner, MemberAccess::Direct)
                    } else if qualifier.is("super") {
                        (owner, MemberAccess::Super)
                    } else {
                        if !qualifier.ident()
                            || bindings.contains_key(&qualifier.text.to_ascii_lowercase())
                            || self.visible_member_type(owner, qualifier.text).is_some()
                        {
                            continue;
                        }
                        (self.type_at(owner, t, j - 2), MemberAccess::Static)
                    };
                    let Some(ty) = self.member_type(class, obj.text, access) else {
                        continue;
                    };
                    receiver = ty;
                } else if obj.is("super") {
                    let Some(&parent) = self.parents.get(owner).and_then(|parents| parents.first())
                    else {
                        continue;
                    };
                    receiver = parent;
                    form = CallForm::Super;
                } else if !obj.is("this") {
                    receiver = bindings
                        .get(&obj.text.to_ascii_lowercase())
                        .copied()
                        .or_else(|| self.visible_member_type(owner, obj.text))
                        .unwrap_or_else(|| {
                            form = CallForm::Static;

                            self.type_at(owner, t, j)
                        });
                }
            }
            if let Some(to) = self.method(receiver, v.text, arity(t, i, false), form) {
                add("CALLS", Some(to), v);
            }
        }
    }

    // Visit nearest declarations first. Interface diamonds and malformed
    // cycles must not revisit the same ancestor through a different path.
    fn hierarchy<'s>(&'s self, class: &'s str) -> impl Iterator<Item = (usize, &'s str)> + 's {
        let mut visited = HashSet::new();
        let mut pending = std::collections::VecDeque::new();
        let mut current = Some((0, class));
        std::iter::from_fn(move || {
            let (depth, name) = current.take().or_else(|| pending.pop_front())?;
            if let Some(parents) = self.parents.get(name) {
                for &parent in parents {
                    if parent != class && visited.insert(parent) {
                        pending.push_back((depth + 1, parent));
                    }
                }
            }
            Some((depth, name))
        })
    }

    fn method(
        &self,
        receiver: &str,
        name: &str,
        count: usize,
        form: CallForm,
    ) -> Option<&'a Symbol> {
        let mut selected: Option<(&Method, usize)> = None;
        for (depth, class) in self.hierarchy(receiver) {
            let key = (format!("{class}.{name}").to_ascii_lowercase(), count);
            let Some(methods) = self.methods.get(&key) else {
                continue;
            };
            for method in methods {
                // A type qualifier cannot select an instance method.
                // Filter before checking same-arity overload ambiguity.
                if matches!(form, CallForm::Static) && !method.is_static {
                    continue;
                }
                // Direct access includes nested classes and @TestVisible calls.
                if method.private && (matches!(form, CallForm::Super) || depth > 0) {
                    continue;
                }
                if let Some((derived, level)) = selected {
                    // Only identical parameter types override. A distinct
                    // overload with the same arity leaves the call ambiguous.
                    if level == depth || derived.parameters != method.parameters {
                        return None;
                    }
                } else {
                    selected = Some((method, depth));
                }
            }
        }
        if let Some((method, _)) = selected {
            return Some(method.symbol);
        }
        // Explicit receivers never consult lexical ancestors. An ambiguous
        // hierarchy match has already stopped lookup above.
        if !matches!(form, CallForm::Bare) {
            return None;
        }
        let (outer, _) = receiver.rsplit_once('.')?;
        let key = (format!("{outer}.{name}").to_ascii_lowercase(), count);
        let mut methods = self.methods.get(&key)?.iter().filter(|m| m.is_static);
        let first = methods.next()?;
        methods.next().is_none().then_some(first.symbol)
    }

    fn constructed_type<'s>(&self, owner: &str, t: &[Token<'s>], open: usize) -> Option<&'s str>
    where
        'a: 's,
    {
        let last = open.checked_sub(1)?;
        if !t[last].ident() {
            return None;
        }
        let keyword = type_start(t, last).checked_sub(1)?;
        t[keyword].is("new").then(|| self.type_at(owner, t, last))
    }

    // A qualified type must resolve as a whole. Keep an unknown binding
    // when its namespace is unavailable so the short name cannot leak in.
    fn type_at<'s>(&self, owner: &str, tokens: &[Token<'s>], last: usize) -> &'s str
    where
        'a: 's,
    {
        let start = type_start(tokens, last);
        let target = if start == last {
            self.types.find(owner, tokens[last].text)
        } else {
            let name: String = tokens[start..=last].iter().map(|t| t.text).collect();
            self.types.find(owner, &name)
        };
        target.map_or("", |s| s.qualified_name.as_str())
    }

    // Only bare receiver names can refer to enclosing static members.
    // Keep a known but unresolved type as a shadowing binding.
    fn visible_member_type(&self, owner: &str, name: &str) -> Option<&'a str> {
        self.member_type(owner, name, MemberAccess::Direct)
            .or_else(|| {
                let (outer, _) = owner.rsplit_once('.')?;
                self.member_type(outer, name, MemberAccess::Static)
            })
    }

    fn member_type(&self, owner: &str, name: &str, access: MemberAccess) -> Option<&'a str> {
        let skip = usize::from(matches!(access, MemberAccess::Super));
        let (declaring, member) = self.hierarchy(owner).skip(skip).find_map(|(_, class)| {
            self.members
                .get(&format!("{class}.{name}").to_ascii_lowercase())
                .map(|member| (class, member))
        })?;
        let Some(s) = member else {
            return Some("");
        };
        // A known field still shadows a type if its own type is a
        // collection or another unsupported declaration.
        let Ok(decl) = tokens(&s.signature) else {
            return Some("");
        };
        let end = initializer(&decl, 0, decl.len()).unwrap_or(decl.len());
        if matches!(access, MemberAccess::Static) && !decl[..end].iter().any(|v| v.is("static")) {
            return None;
        }
        if end < 2 || !decl[end - 1].is(name) || !decl[end - 2].ident() {
            return Some("");
        }
        if declaring != owner && decl[..end].iter().any(|v| v.is("private")) {
            return Some("");
        }
        Some(self.type_at(declaring, &decl, end - 2))
    }
}

#[test]
fn apex_class_qualifiers_exclude_instance_overloads() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "Client.cls".into(),
            language: "Apex".into(),
            content: br#"public class Client {
    public static void send(String s) {}
    public void send(Integer n) {}
    public void instanceOnly() {}
    public static void run() {
        Client.send('ok');
        Client.instanceOnly();
    }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut calls = vec![];
    Index::new(&inv).resolve(&inv.files[0], &mut |r| {
        if r.kind == "CALLS" {
            calls.push(r.to_id)
        }
    });
    let target = inv.files[0]
        .symbols
        .iter()
        .find(|s| s.start_line == 2 && s.kind == "method")
        .expect("static overload");
    assert_eq!(calls, [target.id.clone()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_receivers_scope_and_ambiguous_calls() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, source) in [
            (
                "A.cls",
                "class A { void run() {} void ignore() {} void ignore(Integer n) {} }",
            ),
            ("B.cls", "class B { void run() {} }"),
            (
                "C.cls",
                r#"class C {
    private A stored;
    void test(A arg) {
        arg?.RUN();
        { B arg = new B(); arg.run(); }
        stored.run(); this.done(); arg.run();
        String s = 'B.run()'; // B.run()
        List<Account> l = [SELECT Id FROM Account WHERE Name = :B.run()];
        arg.ignore(); unknown.run(); run();
        for (B arg : items) { arg.run(); }
        arg.run(); holder.b.run();
        for (B arg : items) arg.run();
        arg.run();
    }
    void done() {}
}"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: source.as_bytes().to_owned(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut calls = Vec::new();
        Index::new(&inv).resolve(&inv.files[2], &mut |r| {
            if r.kind == "CALLS" {
                assert!(r.from_id.ends_with(":C.test"));
                let target = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.id == r.to_id)
                    .unwrap();
                if target.name == "ignore" {
                    assert_eq!(target.signature, "void ignore()");
                }
                calls.push((
                    target.qualified_name.clone(),
                    r.evidence.iter().map(|e| e.start_line).collect::<Vec<_>>(),
                ));
            }
        });
        assert_eq!(
            calls,
            [
                ("A.run".into(), vec![4, 6, 6, 11, 13]),
                ("B.run".into(), vec![5, 10, 12]),
                ("C.done".into(), vec![6]),
                ("A.ignore".into(), vec![9])
            ]
        );
    }

    #[test]
    fn field_and_property_names_can_repeat_the_type_ignoring_case() {
        for (member, expected) in [
            ("private Worker worker;", "Worker.work"),
            (
                "@InvocableVariable(label='worker') public WORKER worker = new Worker();",
                "Worker.work",
            ),
            (
                "@AuraEnabled public Worker WoRkEr { get; set; }",
                "Worker.work",
            ),
            (
                "class Worker { void work() {} } private Worker worker;",
                "C.Worker.work",
            ),
        ] {
            let source = format!(
                "class C {{ {member} void run() {{ worker.work(); this.WORKER.work(); }} }}"
            );
            let mut inv = Inventory::default();
            for (path, text) in [
                ("Worker.cls", "class Worker { void work() {} }"),
                ("C.cls", source.as_str()),
            ] {
                inv.files.push(File {
                    path: path.into(),
                    language: "Apex".into(),
                    content: text.as_bytes().to_vec(),
                    ..Default::default()
                });
            }
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            for full in [false, true] {
                inv.full = full;
                let mut calls = Vec::new();
                Index::new(&inv).resolve(&inv.files[1], &mut |r| {
                    if r.kind == "CALLS" {
                        let to = inv
                            .files
                            .iter()
                            .flat_map(|f| &f.symbols)
                            .find(|s| s.id == r.to_id)
                            .unwrap();
                        calls.push((to.qualified_name.as_str(), r.evidence.len()));
                    }
                });
                assert_eq!(calls, [(expected, 2)], "{member}");
            }
        }
    }

    #[test]
    fn signature_types_preserve_spelling_and_resolve_in_the_apex_namespace() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, text) in [
            ("Ledger.cls", "class Ledger {}"),
            ("one/Shared.cls", "class Shared {}"),
            ("two/Shared.cls", "class SHARED {}"),
            (
                "Outer.cls",
                r#"class Outer {
                class Ledger {}
                public List<ledger> nested(Map<Id, LEDGER> input) { return null; }
            }"#,
            ),
            (
                "Api.cls",
                r#"class Api {
                public ledger echo(LEDGER input) { return input; }
                public OUTER.ledger transform(List<outer.LEDGER> rows) {return null;}
                public missing.ledger unknown(Shared input) {return null;}
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(
            inv.files[4].symbols[1].signature,
            "public ledger echo(LEDGER input)"
        );
        let mut edges = Vec::new();
        let symbols = || inv.files.iter().flat_map(|f| &f.symbols);
        crate::edges::signature::resolve(&inv, &mut |r| {
            let from = symbols().find(|s| s.id == r.from_id).unwrap();
            let to = symbols().find(|s| s.id == r.to_id).unwrap();
            edges.push((from.name.as_str(), r.kind, to.qualified_name.as_str()));
        });
        for kind in ["USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE"] {
            let mut targets = edges
                .iter()
                .filter(|e| e.1 == kind)
                .map(|e| (e.0, e.2))
                .collect::<Vec<_>>();
            targets.sort();
            assert_eq!(
                targets,
                [
                    ("echo", "Ledger"),
                    ("nested", "Outer.Ledger"),
                    ("transform", "Outer.Ledger")
                ],
                "{kind}"
            );
        }
    }

    #[test]
    fn annotated_method_types_exclude_annotation_arguments_and_parameter_names() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, text) in [
            ("Ledger.cls", "class Ledger {}"),
            ("Input.cls", "class Input {}"),
            (
                "C.cls",
                r#"class C {
                @AuraEnabled(cacheable=true) public static Ledger echo(Ledger Input) { return Input; }
                @AuraEnabled(cacheable=true)
                public static Map<Id, List<Ledger>> group(final Map<String, Ledger> entries, Id id) {return null;}
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut edges = Vec::new();
        crate::edges::signature::resolve(&inv, &mut |r| {
            if matches!(r.kind.as_str(), "PARAM_TYPE" | "RETURNS_TYPE") {
                let from = inv.files[2]
                    .symbols
                    .iter()
                    .find(|s| s.id == r.from_id)
                    .unwrap();
                assert!(from.signature.starts_with("@AuraEnabled(cacheable=true)"));
                assert_eq!(r.to_id, inv.files[0].symbols[0].id);
                edges.push((from.name.as_str(), r.kind));
            }
        });
        assert_eq!(
            edges,
            [
                ("echo", "PARAM_TYPE".into()),
                ("echo", "RETURNS_TYPE".into()),
                ("group", "PARAM_TYPE".into()),
                ("group", "RETURNS_TYPE".into()),
            ]
        );
    }

    #[test]
    fn binding_distinguishes_declaration_headers_from_operands() {
        for (code, expected) in [
            ("{ if (n > w) {} }", None),
            ("{ update as user w; }", None),
            ("{ return w; }", None),
            ("{ invoke(n > w, other); }", None),
            ("{ if (flag) w = null; }", None),
            ("{ Worker[] w; }", Some("")),
            ("{ final Map<String, List<Worker>> w; }", Some("")),
            ("{ for (Outer.Worker w : entries) {} }", Some("Worker")),
            (
                "{ try {} catch (CustomException w) {} }",
                Some("CustomException"),
            ),
        ] {
            let t = tokens(code).unwrap();
            let name = t.iter().position(|v| v.is("w")).unwrap();
            assert_eq!(binding(&t, name, 0), expected, "{code}");
        }
    }

    #[test]
    fn compound_body_end_stops_before_the_following_statement() {
        for stmt in [
            "if (flag) do w.work(); while (flag); else w.work();",
            "while (flag) if (other) w.work(); else w.work();",
            "if (flag) switch on value { when 1 { w.work(); } } else w.work();",
            "try { w.work(); } catch (Exception e) {} finally { w.work(); }",
            "items = new List<Worker>{w};",
        ] {
            let code = format!("{stmt} after();");
            let t = tokens(&code).unwrap();
            let end = statement_end(&t, 0, &mut HashMap::new());
            assert_eq!(t[end + 1].text, "after", "{stmt}");
        }
    }

    fn assert_scoped_calls(source: &str, expected: &[(usize, &str)]) {
        let mut inv = Inventory::default();
        for (path, text) in [
            ("Other.cls", "class Other { void work() {} }"),
            ("Worker.cls", "class Worker { void work() {} }"),
            (
                "Outer.cls",
                "class Outer { class Worker { void work() {} } }",
            ),
            ("C.cls", source),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            Index::new(&inv).resolve(inv.files.last().unwrap(), &mut |r| {
                if r.kind == "CALLS" {
                    let target = inv
                        .files
                        .iter()
                        .flat_map(|f| &f.symbols)
                        .find(|s| s.id == r.to_id)
                        .unwrap();
                    for site in r.evidence {
                        calls.push((site.start_line, target.qualified_name.as_str()));
                    }
                }
            });
            calls.sort_unstable();
            assert_eq!(calls, expected, "full={full}");
        }
    }

    #[test]
    fn typed_when_bindings_shadow_only_within_their_arm() {
        assert_scoped_calls(
            r#"class C {
                Other w;
                void run(SObject obj) {
                    switch on obj {
                        when Account w { w.work(); }
                        WHEN outer.WORKER W {
                            w?.work(); this.w.work();
                            switch on obj {
                                when Missing.Worker w { w.work(); }
                                when Worker w { w.work(); }
                                when else { w.work(); }
                            }
                            w.work();
                        }
                        when else { w.work(); }
                    }
                    w.work();
                }
                void byName(Worker w, SObject obj) {
                    switch on obj { when Account W { w.work(); } }
                    switch on mode { when W, OTHER { w.work(); } }
                    w.work();
                    switch on obj { when Account Worker { worker.work(); } }
                }
            }"#,
            &[
                (7, "Other.work"),
                (7, "Outer.Worker.work"),
                (10, "Worker.work"),
                (11, "Outer.Worker.work"),
                (13, "Outer.Worker.work"),
                (15, "Other.work"),
                (17, "Other.work"),
                (21, "Worker.work"),
                (22, "Worker.work"),
            ],
        );
    }

    #[test]
    fn setter_value_is_typed_and_scoped_to_the_accessor() {
        assert_scoped_calls(
            r#"class C {
                Other value;
                String Text {
                    get { value.work(); return ''; }
                    set { value.work(); }
                }
                @AuraEnabled public Outer.Worker Current {
                    private SET {
                        VALUE?.work();
                        { Worker value; value.work(); }
                        switch on obj { when Account value { value.work(); } }
                        value.work();
                        this.VALUE.work();
                    }
                    get { value.work(); return null; }
                }
                List<Worker> Many { get; set { value.work(); } }
                Missing.Worker Unknown { set { value.work(); } }
                void run() { value.work(); }
            }"#,
            &[
                (4, "Other.work"),
                (9, "Outer.Worker.work"),
                (10, "Worker.work"),
                (12, "Outer.Worker.work"),
                (13, "Other.work"),
                (15, "Other.work"),
                (19, "Other.work"),
            ],
        );
    }

    #[test]
    fn loop_binding_lasts_through_exactly_its_own_conditional() {
        let mut inv = Inventory::default();
        for (path, text) in [
            ("Worker.cls", "class Worker { void work() {} }"),
            ("Other.cls", "class Other { void work() {} }"),
            (
                "C.cls",
                r#"class C {
                Other w;
                void run(List<Worker> ws, Boolean flag) {
                    for (Worker w : ws)
                        if (flag) w.work();
                        else w.work();
                    w.work();
                    if (flag)
                        for (Worker w : ws)
                            if (flag) { w.work(); }
                            else w.work();
                    else w.work();
                    for (Worker w : ws)
                        if (flag)
                            for (Integer i=0; i<2; i++)
                                if (flag) w.work();
                                else w.work();
                        else if (!flag) w.work();
                        else { w.work(); }
                    w.work();
                }
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            Index::new(&inv).resolve(&inv.files[2], &mut |r| {
                if r.kind == "CALLS" {
                    let to = inv
                        .files
                        .iter()
                        .flat_map(|f| &f.symbols)
                        .find(|s| s.id == r.to_id)
                        .unwrap();
                    calls.push((
                        to.qualified_name.as_str(),
                        r.evidence.iter().map(|e| e.start_line).collect::<Vec<_>>(),
                    ));
                }
            });
            assert_eq!(
                calls,
                [
                    ("Worker.work", vec![5, 6, 10, 11, 16, 17, 18, 19]),
                    ("Other.work", vec![7, 12, 20])
                ]
            );
        }
    }

    #[test]
    fn unbraced_control_flow_assignments_preserve_receiver_types() {
        let mut inv = Inventory::default();
        for (path, text) in [
            ("Worker.cls", "class Worker { void work() {} }"),
            ("Other.cls", "class Other { void work() {} }"),
            (
                "C.cls",
                r#"class C {
                Other w;
                void run(Worker w, Boolean flag) {
                    if (flag) w = new Worker(); else w = new Worker();
                    w.work();
                    do w = new Worker(); while (flag);
                    w.work();
                    { final Other w = new Other(); w.work(); }
                    w.work();
                    this.w.work();
                }
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            Index::new(&inv).resolve(&inv.files[2], &mut |r| {
                if r.kind == "CALLS" {
                    let to = inv
                        .files
                        .iter()
                        .flat_map(|f| &f.symbols)
                        .find(|s| s.id == r.to_id)
                        .unwrap();
                    calls.push((
                        to.qualified_name.as_str(),
                        r.evidence.iter().map(|e| e.start_line).collect::<Vec<_>>(),
                    ));
                }
            });
            assert_eq!(
                calls,
                [("Worker.work", vec![5, 7, 9]), ("Other.work", vec![8, 10])]
            );
        }
    }

    #[test]
    fn local_declarators_bind_in_order_and_restore_the_enclosing_scope() {
        let mut inv = Inventory::default();
        for (path, text) in [
            (
                "Worker.cls",
                "class Worker { void work() {} Worker copy() { return this; } }",
            ),
            (
                "Other.cls",
                "class Other { void work() {} Worker copy() { return new Worker(); } }",
            ),
            (
                "C.cls",
                r#"class C {
                Other second;
                void run(Worker seed) {
                    Worker first = new Worker(), helper = new Worker();
                    helper.work();
                    {
                        Worker a = second.copy(), second = a.copy(), third;
                        second.work();
                        third = seed;
                        third.work();
                    }
                    second.work();
                    for (Worker x = seed, second = x.copy(); ready; ready = false) second.work();
                    second.work();
                    {
                        Worker p, second;
                        second = seed;
                        second.work();
                    }
                    {
                        Map<Id, List<Worker>> map = new Map<Id, List<Worker>>{}, second;
                        second.work();
                    }
                    invoke(first, second);
                    second.work();
                }
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            Index::new(&inv).resolve(&inv.files[2], &mut |r| {
                if r.kind == "CALLS" {
                    let to = inv
                        .files
                        .iter()
                        .flat_map(|f| &f.symbols)
                        .find(|s| s.id == r.to_id)
                        .unwrap();
                    calls.push((
                        to.qualified_name.as_str(),
                        r.evidence.iter().map(|e| e.start_line).collect::<Vec<_>>(),
                    ));
                }
            });
            assert_eq!(
                calls,
                [
                    ("Worker.work", vec![5, 8, 10, 13, 18]),
                    ("Other.copy", vec![7]),
                    ("Worker.copy", vec![7, 13]),
                    ("Other.work", vec![12, 14, 25]),
                ]
            );
        }
    }

    #[test]
    fn multiple_fields_share_the_type_but_own_their_initializers() {
        let mut inv = Inventory::default();
        for (path, text) in [
            ("Worker.cls", "class Worker { void work() {} }"),
            (
                "Factory.cls",
                "class Factory { static Worker create(Integer x, Integer y) { return new Worker(); } }",
            ),
            (
                "C.cls",
                r#"class C {
                Worker first, second;
                private Worker left = Factory.create(1, 2), right = new Worker();
                Map<String, List<Worker>> byName = new Map<String, List<Worker>>{
                    'a' => new List<Worker>{Factory.create(1, 2), new Worker()}
                }, other;
                void run() { first.work(); second.work(); this.left.work(); right.work(); }
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let file = &inv.files[2];
        let fields: Vec<_> = file.symbols.iter().filter(|s| s.kind == "field").collect();
        assert_eq!(
            fields.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["first", "second", "left", "right", "byName", "other"]
        );
        for field in &fields {
            assert_eq!(
                field.id.as_str(),
                format!(":Apex:C.cls:field:C.{}", field.name)
            );
        }
        assert_eq!(fields[1].signature, "Worker second");
        assert_eq!(fields[3].signature, "private Worker right = new Worker()");
        assert_eq!(fields[5].signature, "Map<String, List<Worker>> other");
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            Index::new(&inv).resolve(file, &mut |r| {
                let from = file.symbols.iter().find(|s| s.id == r.from_id).unwrap();
                let to = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.id == r.to_id)
                    .unwrap();
                calls.push((
                    from.name.as_str(),
                    r.kind,
                    to.qualified_name.as_str(),
                    r.evidence.len(),
                ));
            });
            assert_eq!(
                calls,
                [
                    ("left", "CALLS".into(), "Factory.create", 1),
                    ("right", "CONSTRUCTS".into(), "Worker", 1),
                    ("byName", "CALLS".into(), "Factory.create", 1),
                    ("byName", "CONSTRUCTS".into(), "Worker", 1),
                    ("run", "CALLS".into(), "Worker.work", 4)
                ]
            );
        }
    }

    #[test]
    fn field_initializers_resolve_calls_in_both_profiles() {
        let mut inv = Inventory::default();
        for (path, text) in [
            (
                "Worker.cls",
                "class Worker { Integer value() { return 2; } }",
            ),
            (
                "Factory.cls",
                "class Factory { static Worker create() { return new Worker(); } }",
            ),
            (
                "Consumer.cls",
                r#"class Consumer {
                static Worker globalWorker = Factory.create();
                Worker worker = new Worker();
                Integer count = worker.value();
                List<Worker> workers = new List<Worker>{ Factory.create() };
                String literal = 'Factory.create()';
                @InvocableVariable(label='Factory.create()') String label;
                Worker missing;
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            Index::new(&inv).resolve(&inv.files[2], &mut |r| {
                let target = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.id == r.to_id)
                    .unwrap();
                let from = inv.files[2]
                    .symbols
                    .iter()
                    .find(|s| s.id == r.from_id)
                    .unwrap();
                calls.push((
                    from.name.as_str(),
                    r.kind,
                    target.qualified_name.as_str(),
                    r.evidence[0].start_line,
                ));
            });
            assert_eq!(
                calls,
                [
                    ("globalWorker", "CALLS".into(), "Factory.create", 2),
                    ("worker", "CONSTRUCTS".into(), "Worker", 3),
                    ("count", "CALLS".into(), "Worker.value", 4),
                    ("workers", "CALLS".into(), "Factory.create", 5),
                ]
            );
        }
    }

    #[test]
    fn nested_types_take_precedence_in_declarations_and_constructors() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, text) in [
            ("Worker.cls", "class Worker { void work() {} }"),
            (
                "Outer.cls",
                r#"class Outer {
                class Worker { void work() {} }
                Worker stored;
                void run(Worker arg) {
                    arg.work();
                    stored.work();
                    new Worker().work();
                    Outer.Worker w=new Outer.Worker();
                    w.work();
                    new Outer.Worker().work();
                    new Missing.Worker().work();
                }
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                content: text.as_bytes().to_vec(),
                language: "Apex".into(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut edges = Vec::new();
        Index::new(&inv).resolve(&inv.files[1], &mut |r| {
            if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                let to = inv
                    .files
                    .iter()
                    .flat_map(|f| &f.symbols)
                    .find(|s| s.id == r.to_id)
                    .unwrap();
                edges.push((r.kind, to.qualified_name.clone(), r.evidence.len()));
            }
        });
        assert_eq!(
            edges,
            [
                ("CALLS".into(), "Outer.Worker.work".into(), 5),
                ("CONSTRUCTS".into(), "Outer.Worker".into(), 3)
            ]
        );
    }

    #[test]
    fn inheritance_uses_enclosing_types_before_global_names() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, text) in [
            ("Base.cls", "virtual class Base {}"),
            ("Other.cls", "class Other { interface Contract {} }"),
            (
                "Outer.cls",
                r#"class Outer {
                virtual class Base {}
                interface Contract {}
                interface Derived extends Contract {}
                class Child extends bASE implements Derived, Other.Contract,
                    Database.Batchable<Map<String, Base>>, Missing.Contract {}
            }"#,
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                language: "Apex".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut edges = Vec::new();
        Index::new(&inv).resolve(&inv.files[2], &mut |r| {
            let target = inv
                .files
                .iter()
                .flat_map(|f| &f.symbols)
                .find(|s| s.id == r.to_id);
            edges.push((r.kind, target.map_or(r.to_id, |s| s.qualified_name.clone())));
        });
        assert_eq!(
            edges,
            [
                ("EXTENDS".into(), "Outer.Contract".into()),
                ("INHERITS".into(), "Outer.Contract".into()),
                ("EXTENDS".into(), "Outer.Base".into()),
                ("INHERITS".into(), "Outer.Base".into()),
                ("IMPLEMENTS".into(), "Outer.Derived".into()),
                ("IMPLEMENTS".into(), "Other.Contract".into()),
                (
                    "IMPLEMENTS".into(),
                    "external:type:Database.Batchable".into()
                ),
                ("IMPLEMENTS".into(), "external:type:Missing.Contract".into())
            ]
        );
    }

    #[test]
    fn enclosing_static_receivers_respect_lexical_shadowing() {
        assert_scoped_calls(
            r#"class Host {
                private static Worker shared;
                public static Outer.Worker current { get; set; }
                Worker instanceOnly;
                static Missing.Worker unknown;
                static Other Worker;
                class Inner {
                    void run() {
                        SHARED?.work();
                        current.work();
                        { Other shared; shared.work(); }
                        shared.work();
                        { Missing shared; shared.work(); }
                        instanceOnly.work();
                        this.shared.work();
                        unknown.work();
                        worker.work();
                        Host.shared.work();
                        Host.instanceOnly.work();
                    }
                    void arg(Other SHARED, Missing Host) {
                        shared.work();
                        Host.shared.work();
                    }
                }
                class Local {
                    Other shared;
                    void run() { shared.work(); this.shared.work(); }
                }
            }"#,
            &[
                (9, "Worker.work"),
                (10, "Outer.Worker.work"),
                (11, "Other.work"),
                (12, "Worker.work"),
                (17, "Other.work"),
                (18, "Worker.work"),
                (22, "Other.work"),
                (28, "Other.work"),
                (28, "Other.work"),
            ],
        );
    }

    #[test]
    fn inherited_receivers_precede_enclosing_static_fields() {
        assert_scoped_calls(
            r#"virtual class Base { protected Other shared; }
            class Host {
                class Worker { void work() {} }
                static Worker shared, second;
                class Child extends Base {
                    void run() {
                        shared.work();
                        this.shared.work();
                        super.shared.work();
                        second.work();
                        Host.shared.work();
                    }
                }
            }"#,
            &[
                (7, "Other.work"),
                (8, "Other.work"),
                (9, "Other.work"),
                (10, "Host.Worker.work"),
                (11, "Host.Worker.work"),
            ],
        );
    }

    #[test]
    fn only_unqualified_calls_can_fall_back_to_enclosing_static_methods() {
        assert_scoped_calls(
            r#"virtual class Base { protected void inherited() {} }
            class Host {
                private STATIC void helper() {}
                static void inherited() {}
                static void local() {}
                void instanceOnly() {}
                static void ambiguous(Integer x) {}
                static void ambiguous(String x) {}
                static void masked(Integer x) {}
                class Inner extends Base {
                    void local() {}
                    void masked(Integer x) {}
                    void masked(String x) {}
                    void run(Inner other) {
                        HELPER();
                        Host.helper();
                        this.helper();
                        other.helper();
                        new Inner().helper();
                        instanceOnly();
                        inherited();
                        local();
                        ambiguous(1);
                        masked(1);
                    }
                }
            }"#,
            &[
                (15, "Host.helper"),
                (16, "Host.helper"),
                (21, "Base.inherited"),
                (22, "Host.Inner.local"),
            ],
        );
    }

    #[test]
    fn interface_receivers_follow_parent_declarations_in_both_profiles() {
        assert_scoped_calls(
            r#"interface Parent { void work(); }
            interface Child extends Parent {}
            class APIs { interface Extra extends Parent { void ping(); } }
            interface Combined extends Child, APIs.Extra {}
            interface Cycle extends Cycle {}
            class Client {
                void run(Child arg, Combined both, Cycle invalid) {
                    arg.work();
                    both.work();
                    both.ping();
                    invalid.work();
                }
            }"#,
            &[
                (8, "Parent.work"),
                (9, "Parent.work"),
                (10, "APIs.Extra.ping"),
            ],
        );
    }

    #[test]
    fn inherited_members_use_declaration_scope_and_overloads_remain_ambiguous() {
        assert_scoped_calls(
            r#"virtual class Base {
                class Worker { void work() {} }
                protected Worker handler;
                public Worker helper { get; set; }
                private Worker hidden;
                public virtual void act(Integer n) {}
                public virtual void reset(Integer n) {}
            }
            class Child extends Base {
                void act(String name) {}
                public override void reset(final INTEGER other) {}
                void run() {
                    handler.work();
                    this.handler.work();
                    helper.work();
                    hidden.work();
                    act(1);
                    this.act('x');
                    reset(1);
                    super.act(1);
                    { Other handler; handler.work(); }
                }
            }"#,
            &[
                (13, "Base.Worker.work"),
                (14, "Base.Worker.work"),
                (15, "Base.Worker.work"),
                (19, "Child.reset"),
                (20, "Base.act"),
                (21, "Other.work"),
            ],
        );
    }

    #[test]
    fn private_methods_remain_directly_callable_but_are_not_inherited() {
        assert_scoped_calls(
            r#"class Host {
                private static void helper() {}
                @TestVisible private static void checked() {}
                class Inner {
                    private void local() {}
                    void run() { Host.helper(); }
                }
                void run(Inner value) { value.local(); }
            }
            @isTest class HostTest {
                @isTest static void test() { Host.checked(); }
            }
            class Sub extends Host {
                void run() { helper(); this.helper(); super.helper(); }
            }
            class A extends B { void run() { nonexistent(); } }
            class B extends A {}"#,
            &[
                (6, "Host.helper"),
                (8, "Host.Inner.local"),
                (11, "Host.checked"),
            ],
        );
    }

    #[test]
    fn initializer_blocks_and_inherited_calls_keep_their_owners() {
        let source = b"class C extends Outer.Base {
            class Worker { void work() {} }
            static { new Worker().work(); }
            { Worker first = new C.Worker(); first.work(); reset(); }
            Worker item;
            C item() { item.work(); return this; }
            void reset(Integer n) {}
            void run() { reset(); this.reset(); super.reset(); reset(1); hidden(); }
        }
        class Outer { virtual class Base extends Root {} }
        virtual class Root { protected void reset() {} private void hidden() {} }";
        let mut inv = Inventory::default();
        inv.files.push(File {
            path: "C.cls".into(),
            language: "Apex".into(),
            content: source.to_vec(),
            ..Default::default()
        });
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            inv.full = full;
            let file = &inv.files[0];
            let mut calls = Vec::new();
            Index::new(&inv).resolve(file, &mut |r| {
                if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                    let name = |id: &str| {
                        file.symbols
                            .iter()
                            .find(|s| s.id == id)
                            .unwrap()
                            .qualified_name
                            .as_str()
                    };
                    calls.push((name(&r.from_id), name(&r.to_id), r.evidence.len()));
                }
            });
            calls.sort_unstable();
            assert_eq!(
                calls,
                [
                    ("C", "C.Worker", 2),
                    ("C", "C.Worker.work", 2),
                    ("C", "Root.reset", 1),
                    ("C.item", "C.Worker.work", 1),
                    ("C.run", "C.reset", 1),
                    ("C.run", "Root.reset", 3),
                ]
            );
        }
    }

    #[test]
    fn overloads_distinguish_type_arguments_from_comparisons() {
        let source = b"class C {
            void accept(Type t) {}
            void accept(Type t, Integer n) {}
            void check(Boolean a) {}
            void check(Boolean a, Boolean b) {}
            void collect(Map<String, Integer> values) {}
            void run(Object item, Integer a, Integer b, Integer c, Integer d) {
                accept(Map<String, Integer>.class);
                accept(Map<String, List<Map<Id, Account>>>.CLASS, 1);
                check(a < b, c > d);
                check(item instanceof Map<String, List<Account>>);
                check(a < b, item instanceof Map<String, List<Map<Id, Account>>>);
                collect(new System.Map<String, Integer>());
            }
        }";
        let mut inv = Inventory::default();
        inv.files.push(File {
            path: "C.cls".into(),
            language: "Apex".into(),
            content: source.to_vec(),
            ..Default::default()
        });
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            inv.full = full;
            let file = &inv.files[0];
            let mut calls = Vec::new();
            Index::new(&inv).resolve(file, &mut |r| {
                if r.kind == "CALLS" {
                    let target = file.symbols.iter().find(|s| s.id == r.to_id).unwrap();
                    for site in r.evidence {
                        calls.push((site.start_line, target.signature.as_str()));
                    }
                }
            });
            calls.sort_unstable();
            assert_eq!(
                calls,
                [
                    (8, "void accept(Type t)"),
                    (9, "void accept(Type t, Integer n)"),
                    (10, "void check(Boolean a, Boolean b)"),
                    (11, "void check(Boolean a)"),
                    (12, "void check(Boolean a, Boolean b)"),
                    (13, "void collect(Map<String, Integer> values)"),
                ],
                "full={full}"
            );
        }
    }

    #[test]
    fn qualified_bases_shadowed_receivers_and_overloads() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, text) in [
            (
                "Outer.cls",
                "class Outer { virtual class Base {} interface I {} class Worker { void length() {} } }",
            ),
            (
                "Worker.cls",
                "class Worker {
                void length() {}
                void work(Map<Id, Account> m, Integer i) {}
                void work(String s) {}
                void work(Integer n) {}
            }",
            ),
            (
                "Child.cls",
                "class Child extends Outer.Base implements Outer.I, vendor.External {
                Worker value; List<String> worker = new List<String>();
                void run(String value, Worker w, Outer.Worker nested, Missing.Worker missing) {
                    value.length();
                    this.value.length();
                    { String w; w.length(); }
                    w.work(new Map<Id, Account>(), Math.max(1, 2));
                    w.work('ambiguous');
                    nested.length(); missing.length(); worker.length(); this.worker.length();
                }
            }",
            ),
        ] {
            inv.files.push(File {
                path: path.into(),
                content: text.as_bytes().to_vec(),
                language: "Apex".into(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut edges = Vec::new();
        Index::new(&inv).resolve(&inv.files[2], &mut |r| {
            let target = inv
                .files
                .iter()
                .flat_map(|f| &f.symbols)
                .find(|s| s.id == r.to_id);
            let name = match target {
                Some(s) if s.name == "work" => s.signature.clone(),
                Some(s) => s.qualified_name.clone(),
                None => r.to_id,
            };
            edges.push((
                r.kind,
                name,
                r.evidence.iter().map(|e| e.start_line).collect::<Vec<_>>(),
            ));
        });
        assert_eq!(
            edges,
            [
                ("EXTENDS".into(), "Outer.Base".into(), vec![1]),
                ("INHERITS".into(), "Outer.Base".into(), vec![1]),
                ("IMPLEMENTS".into(), "Outer.I".into(), vec![1]),
                (
                    "IMPLEMENTS".into(),
                    "external:type:vendor.External".into(),
                    vec![1]
                ),
                ("CALLS".into(), "Worker.length".into(), vec![5]),
                (
                    "CALLS".into(),
                    "void work(Map<Id, Account> m, Integer i)".into(),
                    vec![7]
                ),
                ("CALLS".into(), "Outer.Worker.length".into(), vec![9])
            ]
        );
    }
}
