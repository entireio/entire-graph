//! JSX render sites share the ordinary CALLS edge, including its evidence.
use super::*;
use crate::syntax::js_scopes::{Component, Render};

#[derive(Default)]
pub(super) struct Renders {
    positions: HashMap<(String, String), usize>,
    edges: Vec<Relation>,
}

fn named_export(source: &str, name: &str, start: usize) -> bool {
    let masked = resolver::masked(source);
    let source = masked.as_str();
    if let Some(prefix) = source.get(..start).filter(|s| s.trim_end().ends_with(',')) {
        // A subsequent declarator shares the export of the whole statement.
        let (mut exported, mut depth) = (false, 0i32);
        for token in re!(r"\b(export\s+)?(?:const|let|var)\s+|[;{}()\[\]]").captures_iter(prefix) {
            match token[0].as_bytes()[0] {
                b'(' | b'{' | b'[' => depth += 1,
                b')' | b'}' | b']' => depth -= 1,
                _ if depth == 0 => exported = token.get(1).is_some(),
                _ => {}
            }
        }
        if exported && depth == 0 {
            return true;
        }
    }
    re!(r"\bexport\s+(?:async\s+)?(?:function|class|const|let|var)\s+([A-Za-z_$][\w$]*)")
        .captures_iter(source)
        .any(|c| &c[1] == name)
        || modules::local_export_lists(source).any(|list| {
            list.split(',').any(|item| {
                let mut fields = item.split_whitespace();
                fields.next() == Some(name)
                    && match fields.next() {
                        None => true,
                        Some("as") => fields.next() == Some(name) && fields.next().is_none(),
                        _ => false,
                    }
            })
        })
}

fn target<'a>(
    file: &File,
    site: &Render,
    global: &ByName<'a>,
    modules: &modules::Modules<'a>,
) -> Option<&'a Symbol> {
    let unique = |mut items: Vec<&'a Symbol>| if items.len() == 1 { items.pop() } else { None };
    match &site.target {
        Component::Local { start, method } => {
            let name = site.tag.rsplit('.').next()?;
            unique(
                global
                    .get(name)?
                    .iter()
                    .copied()
                    .filter(|s| {
                        s.file_path == file.path
                            && !s.bodyless
                            && s.source_start_byte == *start
                            && if *method {
                                s.kind == "method"
                            } else {
                                matches!(s.kind.as_str(), "function" | "class")
                            }
                    })
                    .collect(),
            )
        }
        Component::Import {
            module,
            member,
            imported_member,
        } => {
            let (i, ..) = modules.resolve(&file.path, module)?;
            let mut paths = HashSet::new();
            let mut alias = None;
            let mut forwarders = Vec::new();
            let (i, _) = imports::follow_js_member(
                modules,
                i,
                member,
                &mut alias,
                &mut paths,
                &mut forwarders,
            );
            let name = alias.as_deref().unwrap_or(member);
            modules.follow(i, name, 0, &mut paths);
            let forwarded_default = !forwarders.is_empty()
                && (name == "default" || modules.local_export(i, "default") == Some(name));
            for path in forwarders {
                paths.remove(path);
            }
            if name == "default" && imported_member.is_none() {
                if let Some(component) = modules
                    .js_symbols(modules.path(i))
                    .iter()
                    .find(|s| s.kind == "component")
                {
                    return Some(component);
                }
            }
            let name = if name == "default" {
                let path = modules.path(i);
                let name = path.rsplit('/').next()?.split('.').next()?;
                global
                    .get(name)?
                    .iter()
                    .any(|s| s.file_path == path && s.signature.starts_with("export default "))
                    .then_some(name)?
            } else {
                name
            };
            // The ordinary call index excludes variables. Only member tags
            // can use an object binding, and only in the resolved modules.
            let objects = paths
                .iter()
                .filter(|_| imported_member.is_some())
                .flat_map(|path| modules.js_symbols(path))
                .filter(|s| s.kind == "variable" && s.name == name);
            let declaration = unique(
                global
                    .get(name)
                    .into_iter()
                    .flatten()
                    .copied()
                    .chain(objects)
                    .filter(|s| {
                        !s.bodyless
                            && !s.local
                            && s.container_id.is_empty()
                            && (matches!(s.kind.as_str(), "function" | "class")
                                || (imported_member.is_some() && s.kind == "variable"))
                            && paths.contains(s.file_path.as_str())
                            // Wildcard barrels also contribute their own private
                            // symbols. Check a named binding before uniqueness.
                            && (member == "default"
                                || name != member
                                || (forwarded_default && s.file_path == modules.path(i))
                                || modules.js_source(&s.file_path).is_some_and(|src| {
                                    named_export(src, name, s.source_start_byte)
                                }))
                    })
                    .collect(),
            )?;
            let Some(field) = imported_member else {
                return Some(declaration);
            };
            unique(
                global
                    .get(field.as_str())?
                    .iter()
                    .copied()
                    .filter(|s| {
                        s.kind == "method"
                            && !s.bodyless
                            && match declaration.kind.as_str() {
                                "class" => {
                                    s.container_id == declaration.id
                                        && re!(r"^(?:public\s+)?static\s+").is_match(&s.signature)
                                }
                                "variable" => {
                                    s.js_object_owner != 0
                                        && s.file_path == declaration.file_path
                                        && s.js_object_owner as usize
                                            == declaration.source_start_byte
                                }
                                _ => false,
                            }
                    })
                    .collect(),
            )
        }
    }
}

impl Renders {
    pub fn new(
        file: &File,
        sites: &[Render],
        global: &ByName<'_>,
        modules: &modules::Modules<'_>,
        positions: Option<&scip::Sites<'_>>,
    ) -> Self {
        let mut result = Self::default();
        // Only module-bound tags are stable across lexical scopes. Resolve
        // each once, including misses, while preserving every site's evidence.
        let mut imports = HashMap::new();
        for site in sites {
            let Some(from) = file
                .symbols
                .iter()
                .filter(|s| {
                    if !file.template_tags.is_empty() {
                        return s.kind == "component";
                    }
                    if s.source_end_byte > s.source_start_byte {
                        (s.source_start_byte..s.source_end_byte).contains(&site.pos)
                    } else {
                        (s.start_line..=s.end_line).contains(&site.line)
                    }
                })
                .min_by_key(|s| {
                    if s.source_end_byte > s.source_start_byte {
                        s.source_end_byte - s.source_start_byte
                    } else {
                        usize::MAX
                    }
                })
            else {
                continue;
            };
            let resolve = || target(file, site, global, modules);
            let to = match site.target {
                Component::Local { .. } => resolve(),
                Component::Import { .. } => {
                    *imports.entry(site.tag.as_str()).or_insert_with(resolve)
                }
            };
            let Some(to) = to else {
                continue;
            };
            let idx = result
                .positions
                .entry((from.id.clone(), to.id.clone()))
                .or_insert_with(|| {
                    let (scope, resolution) = match site.target {
                        Component::Local { .. } => ("file", "exact"),
                        Component::Import { .. } => ("module", "import_resolved"),
                    };
                    let mut r = resolved_call(
                        from,
                        to,
                        0.95,
                        if file.template_tags.is_empty() {
                            "JSX opening tag resolved to component declaration"
                        } else {
                            "Template opening tag resolved to component declaration"
                        },
                        scope,
                        resolution,
                    );
                    // A component rendering itself is recursion, marked so.
                    mark_recursive(&mut r, from);
                    result.edges.push(r);
                    result.edges.len() - 1
                });
            if let Some(positions) = positions {
                let member = site.tag.rsplit('.').next().unwrap_or_default();
                let at = site.pos + 1 + site.tag.len() - member.len();
                if file.template_tags.is_empty() {
                    // JSX positions identify the opening '<'. A normalized
                    // member spelling may differ from the original source.
                    if file
                        .content
                        .get(site.pos + 1..site.pos + 1 + site.tag.len())
                        == Some(site.tag.as_bytes())
                    {
                        positions.token(&result.edges[*idx], member, at);
                    } else {
                        positions.omit(&result.edges[*idx], 1);
                    }
                } else {
                    positions.markup(&result.edges[*idx], member, at);
                }
            }
            if modules.full() {
                append_evidence(
                    &mut result.edges[*idx],
                    Evidence::new("render_site", &file.path, site.line, site.line, &site.tag),
                );
            }
        }
        result
    }

    pub fn merge(&mut self, edge: &mut Relation) {
        if edge.kind != "CALLS" || self.edges.is_empty() {
            return;
        }
        if let Some(i) = self
            .positions
            .remove(&(edge.from_id.clone(), edge.to_id.clone()))
        {
            let render = &mut self.edges[i];
            for site in render.evidence.drain(..) {
                append_evidence(edge, site)
            }
            edge.evidence_dropped += render.evidence_dropped;
            render.from_id.clear();
        }
    }

    pub fn flush(self, emit: &mut dyn FnMut(Relation)) {
        for edge in self.edges {
            if !edge.from_id.is_empty() {
                emit(edge)
            }
        }
    }
}
