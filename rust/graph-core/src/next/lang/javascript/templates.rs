// The markup view preserves line positions and contains only template bodies.
// Keep template references separate from ordinary JS and TS expression scans.
use super::*;
use crate::fallback::vue::{attributes, comment, pre, raw_text, raw_text_end, tag, void_element};
use crate::syntax::js_scopes::stores::{Access, Stores};
use crate::syntax::js_scopes::InlineBindings;

pub(super) type Registry<'a> = HashMap<String, Option<&'a Symbol>>;
fn key(name: &str) -> String {
    name.replace('-', "").to_ascii_lowercase()
}
// Setup bindings are case sensitive. A ref named panel cannot hide Panel.
// Try the literal tag, its camelCase spelling and then PascalCase.
fn setup_tag<'a, 'r>(bindings: &'r Registry<'a>, tag: &str) -> Option<&'r Option<&'a Symbol>> {
    if bindings.is_empty() || bindings.contains_key(tag) {
        return bindings.get(tag);
    }
    let mut camel = String::new();
    let mut upper = false;
    for ch in tag.chars() {
        if ch == '-' {
            upper = true;
        } else {
            camel.push(if upper { ch.to_ascii_uppercase() } else { ch });
            upper = false;
        }
    }
    if let Some(target) = bindings.get(&camel) {
        return Some(target);
    }
    camel.get_mut(..1)?.make_ascii_uppercase();
    bindings.get(&camel)
}

fn add<'a>(r: &mut Registry<'a>, name: &str, target: Option<&'a Symbol>) {
    r.entry(name.to_owned())
        .and_modify(|old| {
            if old.map(|s| &s.id) != target.map(|s| &s.id) {
                *old = None
            }
        })
        .or_insert(target);
}
fn binding<'a>(
    inv: &'a Inventory,
    modules: &modules::Modules,
    f: &File,
    b: &imports::Binding,
) -> Option<&'a Symbol> {
    // A named or namespace import shadows global tags but is not the SFC.
    if b.js_non_default {
        return None;
    }
    // Both literal and expression import scans can report the same require.
    let spec = b.raw.first()?;
    if b.raw.iter().any(|s| s != spec) {
        return None;
    }
    component(target(inv, modules, f, spec)?.0)
}
// Match vuejs/core packages/shared/src/domTagConfig.ts and Vue built-ins.
// A lowercase tag outside those case-sensitive sets can be a component.
fn native(tag: &str) -> bool {
    static NATIVE: std::sync::LazyLock<HashSet<&str>> = std::sync::LazyLock::new(|| {
        "
component slot template base-transition BaseTransition transition Transition transition-group TransitionGroup keep-alive
KeepAlive teleport Teleport suspense Suspense html body base head link meta style title address
article aside footer header h1 h2 h3 h4 h5 h6 hgroup nav section div dd dl dt figcaption figure
picture hr img li main ol p pre ul a b abbr bdi bdo br cite code data dfn em i kbd mark q rp rt
ruby s samp small span strong sub sup time u var wbr area audio map track video embed object
param source canvas script noscript del ins caption col colgroup table thead tbody td th tr
button datalist fieldset form input label legend meter optgroup option output progress select
textarea details dialog menu summary tfoot blockquote iframe svg animate animateMotion
animateTransform circle clipPath defs desc ellipse filter foreignObject g image line
linearGradient marker mask metadata path pattern polygon polyline radialGradient rect stop
symbol text textPath tspan use view math mi mn mo ms mtext mrow mfrac msqrt semantics
color-profile discard hatch hatchpath mesh meshgradient meshpatch meshrow solidcolor unknown
feBlend feColorMatrix feComponentTransfer feComposite feConvolveMatrix
feDiffuseLighting feDisplacementMap feDistantLight feDropShadow feFlood feFuncA feFuncB feFuncG
feFuncR feGaussianBlur feImage feMerge feMergeNode feMorphology feOffset fePointLight
feSpecularLighting feSpotLight feTile feTurbulence mpath set switch annotation annotation-xml
maction menclose merror mfenced mmultiscripts mover mpadded mphantom mprescripts mroot mspace
mstyle msub msubsup msup mtable mtd mtr munder munderover
maligngroup malignmark mfraction mglyph mlabeledtr mlongdiv mscarries mscarry msgroup msline
msrow mstack none
"
        .split_ascii_whitespace()
        .collect()
    });
    NATIVE.contains(tag)
}

#[derive(Default)]
pub(crate) struct Renders<'a> {
    index: HashMap<String, usize>,
    edges: Vec<Relation>,
    handlers: Vec<Relation>,
    pub(crate) values: Vec<TemplateValue<'a>>,
}

/// A name a template passes on without calling it, as in `:format="money"`.
pub(crate) struct TemplateValue<'a> {
    pub(crate) name: String,
    pub(crate) line: usize,
    /// The name's offset in the file, when the markup spells it literally.
    pub(crate) at: Option<usize>,
    /// Local import name when setup returns it under a template key.
    pub(crate) import: Option<String>,
    /// The component's method or function, if known.
    pub(crate) target: Option<&'a Symbol>,
}
impl Renders<'_> {
    fn add(&mut self, from: &Symbol, to: &Symbol, tag: &str, line: usize, full: bool) -> &Relation {
        let idx = self.index.entry(to.id.clone()).or_insert_with(|| {
            let mut r = script_relation(
                from,
                to,
                "CALLS",
                "Vue opening tag resolved to component declaration",
                "render_site",
                tag,
            );
            r.evidence.clear();
            self.edges.push(r);
            self.edges.len() - 1
        });
        if full {
            append_evidence(
                &mut self.edges[*idx],
                Evidence::new("render_site", &from.file_path, line, line, tag),
            )
        }
        &self.edges[*idx]
    }
    pub(crate) fn merge(&mut self, r: &mut Relation) {
        if r.kind != "CALLS" {
            return;
        }
        if let Some(i) = self.index.remove(&r.to_id) {
            let render = &mut self.edges[i];
            for site in render.evidence.drain(..) {
                append_evidence(r, site)
            }
            r.evidence_dropped += render.evidence_dropped;
            render.to_id.clear();
        }
    }
    pub(crate) fn flush(self, emit: &mut dyn FnMut(Relation)) {
        for edge in self.edges.into_iter().chain(self.handlers) {
            if !edge.to_id.is_empty() {
                emit(edge)
            }
        }
    }
}

impl<'a> Vue<'a> {
    pub(super) fn register(
        &mut self,
        inv: &'a Inventory,
        modules: &modules::Modules<'a>,
        f: &File,
    ) {
        let script = source(f);
        if !script.contains("component") {
            return;
        }
        let mut imports = None;
        let pattern = re!(
            r#"\b(?:Vue|app)\s*\.\s*component\s*\(\s*["']([A-Za-z][A-Za-z0-9-]*)["']\s*,\s*([\w$]+)\s*\)"#
        );
        for m in pattern.captures_iter(script) {
            let (bindings, code, scopes) = imports.get_or_insert_with(|| {
                (
                    imports::template_bindings(f, script, modules),
                    resolver::masked(script),
                    InlineBindings::nested(script),
                )
            });
            let (Some(full), Some(name), Some(reference)) = (m.get(0), m.get(1), m.get(2)) else {
                continue;
            };
            if !code[full.start()..name.start()].contains('(') {
                continue;
            }
            let target = scopes
                .as_ref()
                .filter(|s| !s.shadows(&m[2], reference.start()))
                .and_then(|_| bindings.get(&m[2]))
                .and_then(|b| binding(inv, modules, f, b));
            add(&mut self.globals, &key(&m[1]), target);
        }
    }

    pub(crate) fn templates(
        &self,
        inv: &'a Inventory,
        modules: &modules::Modules<'a>,
        f: &'a File,
        bindings: &imports::Bindings,
        stores: &Stores<'a>,
        scripts: &HashMap<&str, crate::syntax::js_scopes::VueScript>,
        emit: &mut dyn FnMut(Relation),
        positions: Option<&scip::Sites<'_>>,
    ) -> Renders<'a> {
        let mut renders = Renders::default();
        let Some(owner) = component(f) else {
            return renders;
        };
        let ext;
        let (file, bindings) = if let Some(dest) = source(f)
            .trim()
            .is_empty()
            .then(|| {
                f.script_sources
                    .iter()
                    .find_map(|spec| target(inv, modules, f, spec))
            })
            .flatten()
        {
            ext = imports::template_bindings(dest.0, source(dest.0), modules);
            (dest.0, &ext)
        } else if source(f).contains("components") && source(f).contains("import") {
            // Async loaders in an options object are not script bindings.
            ext = imports::template_bindings(f, source(f), modules);
            (f, &ext)
        } else {
            (f, bindings)
        };
        let scope = scripts.get(file.path.as_str());
        let mut script = Registry::default();
        let mut refs = Registry::default();
        let mut handlers = HashMap::new();
        let mut options = HashMap::new();
        for s in &file.symbols {
            if s.kind == "function" && !s.local && crate::unicode::capitalised(&*s.name) {
                add(&mut script, &s.name, Some(s));
            }
            match s.vue.as_deref() {
                Some(VueDeclaration::Option) => {
                    options.insert(s.name.as_str(), s);
                }
                Some(VueDeclaration::Method { template: true }) => {
                    handlers.insert(s.name.as_str(), s);
                }
                Some(VueDeclaration::TemplateNames(names)) => {
                    for name in names {
                        handlers.insert(name.as_str(), s);
                    }
                }
                _ => {}
            }
        }
        for (name, b) in bindings {
            add(&mut script, name, binding(inv, modules, file, b));
        }
        let mut local = Registry::default();
        if let Some(scope) = scope {
            for item in &scope.components {
                let child = if !item.loader.is_empty() {
                    target(inv, modules, file, &item.loader).and_then(|(f, _)| component(f))
                } else {
                    script.get(&item.local).copied().flatten()
                };
                // An unresolved owning key still shadows a global registration.
                add(&mut local, &key(&item.tag), child);
            }
        }
        let mut implicit = Registry::default();
        // The setup compiler merges module bindings first and setup bindings last.
        let mut own = std::collections::HashSet::new();
        if let Some(range) = &file.vue_setup {
            implicit = script;
            if let Some(scope) = scope {
                for (name, in_setup) in &scope.setup_bindings {
                    handlers.remove(name.as_str());
                    // Keep a resolved defineAsyncComponent import.
                    implicit.entry(name.clone()).or_default();
                    if *in_setup {
                        own.insert(name.as_str());
                    }
                }
            }
            for s in &file.symbols {
                if s.kind != "function" || s.local {
                    continue;
                }
                if range.contains(&s.source_start_byte) {
                    own.insert(&s.name);
                } else if own.contains(s.name.as_str()) {
                    continue;
                }
                handlers.insert(s.name.as_str(), s);
            }
        }
        let store_binding = |root: &str| {
            if implicit.contains_key(root) {
                let range = if own.contains(root) {
                    file.vue_setup.clone()?
                } else {
                    0..source(file).len().saturating_sub(1)
                };
                return stores
                    .setup_local(root, &range)
                    .then(|| (root.to_owned(), range.end));
            }
            scope?.setup_values.get(root).cloned()
        };
        let mut handler_index = HashMap::new();
        let markup = String::from_utf8_lossy(&f.vue_template);
        // HTML and Pug callbacks borrow slices of the same original
        // markup view. Derive their offsets without searching by spelling.
        let record = |sites: &scip::Sites<'_>, edge: &Relation, token: &str| {
            let start = (token.as_ptr() as usize).checked_sub(markup.as_ptr() as usize);
            if let Some(start) =
                start.filter(|&at| markup.get(at..at.saturating_add(token.len())) == Some(token))
            {
                sites.markup(edge, token, start);
            } else {
                sites.omit(edge, 1);
            }
        };
        let exposed = scope.map(|script| &script.setup_imports);
        let mut visit = |name: &str, attrs: &str, line: usize, scope: &TemplateScope| {
            let custom = !native(name) && !raw_text(name);
            let child = if custom {
                let k = key(name);
                // Setup bindings compile directly, ahead of both registries.
                setup_tag(&implicit, name)
                    .or_else(|| local.get(&k))
                    .or_else(|| self.globals.get(&k))
                    .copied()
                    .flatten()
            } else {
                None
            };
            if let Some(to) = child {
                let edge = renders.add(owner, to, name, line, inv.full);
                if let Some(sites) = positions {
                    record(sites, edge, name);
                }
            }
            for attr in attributes().captures_iter(attrs) {
                let name = &attr[1];
                let value = attr
                    .iter()
                    .skip(2)
                    .flatten()
                    .next()
                    .map_or("", |m| m.as_str());
                // Decode after tokenization so quoted text stays inside its attribute.
                let raw = value;
                let decoded = html_escape::decode_html_entities(value);
                let value = decoded.as_ref();
                if name == "ref" {
                    add(&mut refs, value, child);
                    continue;
                }
                let listener = name
                    .strip_prefix('@')
                    .or_else(|| name.strip_prefix("v-on:"));
                if let Some(event) = listener {
                    if inv.full {
                        // Vue 2 .native listeners attach to the component's root DOM element.
                        let mut parts = event.split('.');
                        let event = parts.next().unwrap_or("");
                        if custom
                            && !event.is_empty()
                            && !event.starts_with('[')
                            && !parts.any(|m| m == "native")
                        {
                            channel(owner, "LISTENS_ON", event, emit);
                        }
                        channels(owner, value, emit);
                    }
                } else if !name.starts_with(':') && !name.starts_with("v-") {
                    continue;
                }
                // Parse a leading object literal as an expression, not a block.
                let wrapped;
                let value = if listener.is_none() && value.trim_start().starts_with('{') {
                    wrapped = format!("({value})");
                    &wrapped
                } else {
                    value
                };
                let bare = value.trim();
                let passed = name.starts_with(':') || name.starts_with("v-bind:");
                if (listener.is_some() || passed)
                    && crate::syntax::js_scopes::template_identifier(bare)
                    && !scope.shadows(bare, name)
                {
                    let target = handlers.get(bare).copied();
                    // Own listeners are calls below. Ordinary scripts expose
                    // imports only through an explicit setup return key.
                    let import = exposed.and_then(|names| names.get(bare));
                    let visible =
                        file.path == f.path && (file.vue_setup.is_some() || import.is_some());
                    if target.map_or(visible, |_| passed) {
                        let trimmed = raw.trim();
                        let start = (trimmed.as_ptr() as usize)
                            .checked_sub(markup.as_ptr() as usize)
                            .filter(|_| trimmed == bare);
                        renders.values.push(TemplateValue {
                            name: bare.to_owned(),
                            line,
                            at: start,
                            import: import.cloned(),
                            target,
                        });
                    }
                }
                let expr = resolver::masked(value);
                let inline = if re!(r"=>|[{/]|\b(?:function|const|let|var|catch|class|new)\b")
                    .is_match(&expr)
                {
                    let Some(bindings) = InlineBindings::parse::<true>(value) else {
                        continue;
                    };
                    Some(bindings)
                } else {
                    None
                };
                for m in re!(r"(?:^|[^\w$.])([A-Za-z_$][\w$]*)(?:\s*\??\.\s*([A-Za-z_$][\w$]*))?")
                    .captures_iter(&expr)
                {
                    let Some(binding) = m.get(1) else {
                        continue;
                    };
                    let start = binding.start();
                    if expr[..start].trim_end().ends_with('.') {
                        continue;
                    }
                    let Some(full) = m.get(0) else {
                        continue;
                    };
                    let end = full.end();
                    let detail = &expr[start..end];
                    if !expr[end..].trim_start().starts_with('(')
                        && !(listener.is_some() && expr.trim() == detail)
                    {
                        continue;
                    }
                    let (mut root, mut member) = (&m[1], m.get(2).map_or("", |s| s.as_str()));
                    if scope.shadows(root, name)
                        || inline
                            .as_ref()
                            .is_some_and(|s| !s.calls(start) || s.shadows(root, start))
                    {
                        continue;
                    }
                    if root == "this" {
                        root = member;
                        member = ""
                    }
                    let mut to = if root == "$options" {
                        options.get(member).copied()
                    } else {
                        handlers.get(root).copied().filter(|_| member.is_empty())
                    };
                    if to.is_none() && root != "$options" {
                        let mut access = Access::default();
                        let Some((local, pos)) = store_binding(root) else {
                            continue;
                        };
                        access.root = local;
                        access.member = member.into();
                        access.pos = pos;
                        to = stores.target(&access, &self.declarations);
                    }
                    if let Some(to) = to {
                        let mut edge = script_relation(
                            owner,
                            to,
                            "CALLS",
                            "Vue template invokes a script binding",
                            "template_call",
                            detail,
                        );
                        if let Some(sites) = positions {
                            // Wrapping an object adds one leading byte. If
                            // entity decoding changed offsets the original
                            // token cannot be mapped safely.
                            let Some(token) = m.get(2).or_else(|| m.get(1)) else {
                                continue;
                            };
                            let prefix = usize::from(value.len() != decoded.len());
                            if let Some(raw_token) = token
                                .start()
                                .checked_sub(prefix)
                                .filter(|_| raw == decoded)
                                .and_then(|at| raw.get(at..at + token.len()))
                                .filter(|s| *s == token.as_str())
                            {
                                record(sites, &edge, raw_token);
                            } else {
                                sites.omit(&edge, 1);
                            }
                        }
                        edge.evidence[0].start_line = line;
                        edge.evidence[0].end_line = line;
                        if let Some(&index) = handler_index.get(&to.id) {
                            append_evidence(&mut renders.handlers[index], edge.evidence.remove(0));
                        } else {
                            handler_index.insert(to.id.clone(), renders.handlers.len());
                            renders.handlers.push(edge);
                        }
                    }
                }
            }
        };
        let (mut start, mut line) = (0, 1);
        for block in &f.vue_blocks {
            line += markup[start..block.body.start].matches('\n').count();
            start = block.body.start;
            let text = &markup[block.body.clone()];
            if block.pug {
                pug_tags(text, line, &mut visit)
            } else {
                tags(text, line, &mut visit)
            }
        }
        if let Some(scope) = scope {
            ref_calls(inv, file, &scope.refs, &refs, emit)
        }
        renders
    }
}

fn ref_calls(
    inv: &Inventory,
    file: &File,
    calls: &[crate::syntax::js_scopes::RefCall],
    refs: &Registry,
    emit: &mut dyn FnMut(Relation),
) {
    for call in calls {
        let Some(Some(child)) = refs.get(&call.key) else {
            continue;
        };
        let Some(dest) = inv
            .files
            .iter()
            .find(|f| f.path == child.file_path.as_str())
        else {
            continue;
        };
        let src = resolver::masked(source(dest));
        let Some(exposed) = re!(r"\bdefineExpose\s*\(\s*\{([^{}]*)\}\s*\)").captures(&src) else {
            continue;
        };
        let name = call.member.as_str();
        if !exposed[1].split(',').any(|k| k.trim() == name) {
            continue;
        }
        for to in dest
            .symbols
            .iter()
            .filter(|s| s.name == name && s.kind == "function" && !s.local)
        {
            if let Some(from) = file
                .symbols
                .iter()
                .filter(|s| {
                    matches!(s.kind.as_str(), "function" | "method")
                        && (s.source_start_byte..s.source_end_byte).contains(&call.pos)
                })
                .max_by_key(|s| s.source_start_byte)
            {
                emit(script_relation(
                    from,
                    to,
                    "CALLS",
                    "Vue template ref invokes an exposed method",
                    "template_ref",
                    name,
                ));
            }
        }
    }
}

// Loop aliases apply on the element and in its contents. Slot props only
// apply in descendants. Levels are HTML depths or Pug indent widths.
struct TemplateBinding {
    level: usize,
    name: String,
    slot: bool,
}
#[derive(Default)]
struct TemplateScope {
    level: usize,
    bindings: Vec<TemplateBinding>,
}
impl TemplateScope {
    fn enter(&mut self, attrs: &str, level: usize) {
        self.level = level;
        if !attrs.contains("v-for") && !attrs.contains("slot") && !attrs.contains('#') {
            return;
        }
        for attr in attributes().captures_iter(attrs) {
            let name = &attr[1];
            let slot = matches!(name, "v-slot" | "slot-scope")
                || name.starts_with("v-slot:")
                || name.starts_with('#');
            let Some(value) = attr.iter().skip(2).flatten().next().map(|s| s.as_str()) else {
                continue;
            };
            let decoded = html_escape::decode_html_entities(value);
            let value = decoded.as_ref();
            let value = if name == "v-for" {
                let Some(sep) = re!(r"\s+(?:in|of)\s+").find(value) else {
                    continue;
                };
                let aliases = value[..sep.start()].trim();
                aliases.strip_prefix('(').unwrap_or(aliases)
            } else if slot {
                value
            } else {
                continue;
            };
            let pattern = re!(r"(?:^|[,:{\[])\s*(?:\.\.\.)?([A-Za-z_$][\w$]*)");
            for m in pattern.captures_iter(value) {
                let Some(local) = m.get(1) else {
                    continue;
                };
                if !value[local.end()..].trim_start().starts_with(':') {
                    self.bindings.push(TemplateBinding {
                        level,
                        name: local.as_str().to_owned(),
                        slot,
                    })
                }
            }
        }
    }
    fn leave(&mut self, level: usize) {
        while self.bindings.last().is_some_and(|b| b.level >= level) {
            self.bindings.pop();
        }
    }
    fn shadows(&self, name: &str, attr: &str) -> bool {
        self.bindings.iter().any(|b| {
            b.name == name
                && (b.level != self.level || (!b.slot && !matches!(attr, "v-for" | "v-if")))
        })
    }
}

fn pug_tags(
    mut text: &str,
    mut line: usize,
    mut visit: impl FnMut(&str, &str, usize, &TemplateScope),
) {
    let mut scope = TemplateScope::default();
    let pattern = re!(
        r#"^([A-Za-z][A-Za-z0-9-]*)(?:[.#][\w-]+)*(?:\(((?:[^)"']|"[^"]*"|'[^']*')*)\))?(\.)?(?:[ \t\r\n]|$)"#
    );
    let mut blocked = None;
    while !text.is_empty() {
        let body = text.trim_start_matches([' ', '\t']);
        let indent = text.len() - body.len();
        if !body.starts_with(['\n', '\r']) {
            scope.leave(indent);
            if blocked.is_some_and(|d| indent <= d) {
                blocked = None
            }
        }
        let mut consumed = 0;
        if blocked.is_none() {
            if body.starts_with("//") {
                blocked = Some(indent)
            } else if let Some(m) = pattern.captures(body) {
                let attrs = m.get(2).map_or("", |s| s.as_str());
                let literal = pre(attrs);
                if !literal {
                    scope.enter(attrs, indent);
                    visit(&m[1], attrs, line, &scope);
                }
                if literal || m.get(3).is_some() || raw_text(&m[1]) {
                    blocked = Some(indent)
                }
                consumed = indent + m[0].trim_end_matches('\n').len();
            }
        }
        let Some(end) = text[consumed..].find('\n') else {
            return;
        };
        let end = end + consumed + 1;
        line += text[..end].matches('\n').count();
        text = &text[end..];
    }
}

fn tags(text: &str, mut line: usize, mut visit: impl FnMut(&str, &str, usize, &TemplateScope)) {
    let mut scope = TemplateScope::default();
    let mut i = 0;
    let mut skipped = "";
    let mut depth = 0;
    let mut level = 0;
    while let Some(j) = text[i..].find(['<', '{']) {
        let at = i + j;
        line += text[i..at].matches('\n').count();
        let rest = &text[at..];
        let next = if rest.starts_with("<!--") {
            comment(text, at)
        } else if depth > 0
            && rest
                .strip_prefix("</")
                .and_then(|s| s.strip_prefix(skipped))
                .is_some_and(|s| s.starts_with(['>', '/', ' ', '\t', '\r', '\n']))
        {
            depth -= 1;
            at + 1
        } else if depth == 0 && level > 0 && rest.starts_with("</") {
            scope.leave(level);
            level -= 1;
            at + 1
        } else if let Some(body) = rest.strip_prefix("{{").filter(|_| depth == 0) {
            let Some(end) = body.find("}}") else { return };
            at + end + 4
        } else if let Some((name, attrs, end)) =
            rest.starts_with('<').then(|| tag(text, at)).flatten()
        {
            let closed = attrs.trim_end().ends_with('/') || void_element(name);
            let (end, closed) = if !closed && raw_text(name) {
                (raw_text_end(text, name, end), true)
            } else {
                (end, closed)
            };
            if depth > 0 {
                if name == skipped && !closed {
                    depth += 1
                }
            } else if pre(attrs) {
                if !closed {
                    skipped = name;
                    depth = 1;
                }
            } else {
                level += 1;
                scope.enter(attrs, level);
                visit(name, attrs, line, &scope);
                if closed {
                    scope.leave(level);
                    level -= 1;
                }
            }
            end
        } else {
            at + 1
        };
        line += text[at..next].matches('\n').count();
        i = next;
    }
}
