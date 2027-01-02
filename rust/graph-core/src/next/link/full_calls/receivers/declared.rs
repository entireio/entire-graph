//! Extra receiver evidence for language constructs without standalone symbols.
//! Facts belong to their declaring class or method, never to the member name alone.
use super::*;

#[path = "../../../lang/jvm/java_receivers.rs"]
mod java;

#[path = "../../../lang/php/trait_lookup.rs"]
mod php_traits;
use php_traits::php_trait_uses;
#[path = "../../../lang/rust/member_lookup.rs"]
mod chains;
#[path = "../../../lang/python/member_lookup.rs"]
mod python_classes;
#[path = "../../../lang/javascript/member_lookup.rs"]
mod script_exports;
pub(in crate::edges) use chains::pointer_method;
#[path = "../../../lang/dotnet/declared_calls.rs"]
mod dotnet_declared;
#[path = "../../../lang/jvm/declared_calls.rs"]
mod java_enums;
#[path = "../../../lang/c_family/declared_calls.rs"]
mod native_declared;
#[path = "../../../lang/php/declared_calls.rs"]
mod php_declared;

// A matched method name and its offset in the scanned block.
fn token(m: regex::Match<'_>) -> (&str, usize) {
    (m.as_str(), m.start())
}

pub(super) struct PhpProperties<'a> {
    pub(super) owner: &'a Symbol,
    pub(super) types: HashMap<String, String>,
}

#[derive(Default)]
pub(in crate::edges::full_calls) struct Declarations<'a> {
    pub(super) replaced_methods: HashSet<(&'a str, usize)>,
    commonjs_objects: HashMap<&'a str, HashMap<&'a str, &'a Symbol>>,
    js_instances: HashMap<String, Vec<(&'a str, String)>>,
    js_constructors: HashMap<&'a str, imports::Bindings<'a>>,
    python_globals: HashMap<String, Vec<(&'a str, String, String)>>,
    pub(super) properties: HashMap<&'a str, PhpProperties<'a>>,
    constants: HashMap<&'a str, HashSet<String>>,
    // Preserve the direct spellings and bindings for hierarchy evidence.
    // None marks a malformed or unavailable list. Owners without traits have no entry.
    traits: HashMap<&'a str, Option<Vec<(String, type_imports::Choice<'a>)>>>,
    pub(super) php_interpolations: HashMap<&'a str, Vec<std::ops::Range<usize>>>,
    php_requirements: HashSet<&'a str>,
    late_static: HashSet<&'a str>,
    params: HashMap<&'a str, variables::Types>,
    java: java::Declarations<'a>,
}

fn declaration_texts<'a, 's>(
    file: &'a File,
    source: &'s str,
) -> impl Iterator<Item = (&'a Symbol, &'s str)> {
    let offsets = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| i + 1))
        .collect::<Vec<_>>();
    file.symbols.iter().filter_map(move |s| {
        let start = *offsets.get(s.start_line.wrapping_sub(1))?;
        let end = offsets.get(s.end_line).copied().unwrap_or(source.len());
        Some((s, source.get(start..end)?))
    })
}

type SendCall<'s> = dyn FnMut(&str, (&str, usize), &str) + 's;

impl<'a> Declarations<'a> {
    pub(in crate::edges::full_calls) fn collect(
        &mut self,
        file: &'a File,
        type_imports: &type_imports::Index<'a>,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<Diagnostic>,
    ) {
        match file.language.as_str() {
            "PHP" => self.php_declarations(file, type_imports, budget, failures),
            "Java" => self.java_declarations(file),
            _ => {}
        }
    }
}

impl<'a> Calls<'a> {
    fn declared_fields(
        &self,
        idx: &Index<'_>,
        owner: &str,
        block: &str,
        offset: usize,
        vars: &mut Variables,
    ) {
        let params = idx.declared.java.parameters(self);
        // A timeout means we cannot prove that a bare field is
        // visible. Explicit this.field accesses remain available.
        if !matches!(params, Some(None)) {
            for field in idx.fields.get(owner).into_iter().flat_map(|f| f.values()) {
                if let Some(ty) = extensions::field_type(field) {
                    vars.methods
                        .entry(field.name.clone())
                        .or_insert((ty.to_owned(), Source::Property));
                }
            }
        }
        if let Some(Some(params)) = params {
            let start = params.partition_point(|p| p.range.start < offset);
            for p in params[start..]
                .iter()
                .take_while(|p| p.range.start < offset + block.len())
            {
                let ty = hierarchy::strip_generics(&p.ty);
                vars.shadows
                    .entry(p.name.clone())
                    .or_default()
                    .push(variables::Shadow {
                        range: p.range.start - offset..p.range.end - offset,
                        ty: ty.split_whitespace().collect(),
                        source: Source::Parameter,
                        rust: None,
                    });
            }
        }
    }

    pub(super) fn declared_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        vars: &mut Variables,
        decided: &HashSet<usize>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let lang = from.language.as_str();
        let owner = if lang == "C++" && from.kind == "function" {
            from.cpp
                .as_ref()
                .and_then(|m| m.definition_name.rsplit_once("::"))
                .and_then(|(path, _)| self.nearest(idx, from, path, None))
                .map_or("", |s| s.id.as_str())
        } else {
            from.container_id.as_str()
        };
        let reason = "method call resolved from declared receiver type";
        let mut send_target =
            |to: &Symbol, (name, at): (&str, usize), detail: &str, reason: &str| {
                let to = self.definition(to);
                if to.id == from.id {
                    return;
                }
                let mut r = resolved_call(from, to, 0.81, reason, scope(from, to), "type_inferred");
                evidence(&mut r, from, "call_site", detail);
                if let Some(output) = self.sites {
                    output.token(&r, name, offset + at);
                }
                emit(r);
            };
        let mut send = |container: &str, site: (&str, usize), detail: &str| {
            if let Some((to, _)) = idx.lookup(container, site.0) {
                send_target(to, site, detail, reason);
            } else if let Some(to) = self.rust_default_method(from, container, site.0) {
                send_target(to, site, detail, &format!("{reason}{INHERITED}"));
            }
        };
        if matches!(lang, "Java" | "C++" | "Rust") {
            if lang == "Rust" {
                self.rust_locals(idx, from, block, offset, vars);
            } else {
                self.declared_fields(idx, owner, block, offset, vars);
            }
            for c in
                re!(r"\b(\w+)\s*(?:\.|->)\s*(\w+)\s*(?:\.|->)\s*(\w+)\s*\(").captures_iter(block)
            {
                let (Some(c_whole), Some(c_group1), Some(c_group3)) =
                    (c.get(0), c.get(1), c.get(3))
                else {
                    continue;
                };
                // A suffix of a longer chain is not a bare receiver.
                let prefix = block[..c_whole.start()].trim_end();
                if decided.contains(&c_group3.start())
                    || prefix.ends_with('.')
                    || lang != "Java" && prefix.ends_with("->")
                {
                    continue;
                }
                let parent = if matches!(&c[1], "this" | "self") {
                    owner
                } else {
                    let ty = vars
                        .shadow_at(&c[1], c_group1.start())
                        .map(|p| p.0)
                        .or_else(|| vars.methods.get(&c[1]).map(|p| p.0.as_str()))
                        .unwrap_or(&c[1]);
                    let Some(parent) = self.receiver_owner(idx, from, ty, None) else {
                        continue;
                    };
                    &parent.id
                };
                if idx
                    .declared
                    .constants
                    .get(parent)
                    .is_some_and(|values| values.contains(&c[2]))
                {
                    send(parent, token(c_group3), c[0].trim_end_matches('('));
                } else if let Some(ty) = idx.field_declaration(parent, &c[2]).and_then(|field| {
                    // A parameter's fields have the same declaration-backed type
                    // as self's. Prefer its resolved path to a local namesake.
                    if lang == "Rust" {
                        if let Some(owner) = self.rust_field_receiver(field) {
                            return Some(owner);
                        }
                    }
                    self.nearest(idx, field, extensions::field_type(field)?, None)
                }) {
                    send(&ty.id, token(c_group3), c[0].trim_end_matches('('));
                }
            }
        }
        if lang == "Rust" {
            self.rust_declared(idx, from, block, offset, &mut |to, site, detail| {
                if !decided.contains(&site.1) {
                    send_target(to, site, detail, reason)
                }
            });
            return;
        }
        match lang {
            "C#" => {
                self.csharp_declared_constructor(idx, from, block, &mut send);
            }
            "Objective-C" if block.contains("self.") => {
                self.objc_declared(idx, from, block, &mut send);
            }
            "C++" if from.container_id.is_empty() && !owner.is_empty() => {
                self.cpp_declared(block, owner, &mut send);
            }
            "PHP" => {
                self.php_declared(idx, from, block, owner, vars, &mut send);
            }
            "JavaScript" | "TypeScript" if block.contains("this") || block.contains("new") => {
                self.script_aliases(idx, from, block, offset, vars);
            }
            _ => {}
        }
        if matches!(lang, "JavaScript" | "Python") && !self.bindings.is_empty() {
            // Untyped parameters and local bindings have no inferred type,
            // but still take precedence over an imported singleton.
            let mut shadowed = HashSet::new();
            if let Some(names) = from.parameter_names.as_deref().filter(|_| js(lang)) {
                shadowed.extend(names.iter().map(String::as_str));
            } else if let Some((_, rest)) = from.signature.split_once('(') {
                let args = rest.split_once(')').map_or(rest, |(args, _)| args);
                for c in re!(r"(?:^|,)\s*(?:\.\.\.|\*{1,2})?([\w$]+)").captures_iter(args) {
                    let Some(c_group1) = c.get(1) else {
                        continue;
                    };
                    shadowed.insert(c_group1.as_str());
                }
            }
            let pattern = if lang == "JavaScript" {
                js_receiver_calls()
            } else {
                re!(r"\b([\w$]+)\s*\.\s*([\w$]+)\s*\(")
            };
            for c in pattern.captures_iter(block) {
                let (Some(c_group1), Some(c_group2)) = (c.get(1), c.get(2)) else {
                    continue;
                };
                if selector_prefix(&block[..c_group1.start()])
                    || vars.methods.contains_key(&c[1])
                    || shadowed.contains(&c[1])
                {
                    continue;
                }
                let target = if lang == "JavaScript" {
                    self.script_instance(idx, from, &c)
                } else {
                    self.python_instance(idx, from, &c, offset)
                };
                if let Some(target) = target {
                    send(&target.id, token(c_group2), c[0].trim_end_matches('('));
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn export_summary_retains_only_referenced_constructors() {
    let mut source =
        String::from("import {Worker} from './worker';\nexport const client = new Worker();\n");
    for i in 0..256 {
        source.push_str(&format!("import {{unused{i}}} from './lib{i}';\nfunction helper{i}(){{ const local{i} = new Other(); }}\n"));
    }
    let inv = Inventory {
        full: true,
        files: vec![File {
            path: "api.js".into(),
            language: "JavaScript".into(),
            content: source.into_bytes(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut idx = Index::default();
    let file = &inv.files[0];
    let summary =
        crate::syntax::js_scopes::Scan::export_summary(file, None, &mut Vec::new()).unwrap();
    assert_eq!(
        summary.instances,
        [("client".to_owned(), "Worker".to_owned())]
    );
    idx.prepare_js_constructors(file, &modules::Modules::new(&inv), summary);
    let bindings = &idx.declared.js_constructors["api.js"];
    assert_eq!(bindings.len(), 1);
    assert!(bindings.contains_key("Worker"));
    assert!(bindings.capacity() < 8);
}
