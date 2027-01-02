//! Member lookup precedes file proximity for an unqualified call. Only
//! spellings previously suppressed by the compatibility lists enter here.
use super::*;

enum Lookup<'a> {
    Ordinary,
    Free,
    Members(Vec<&'a Symbol>),
    Unknown,
}

impl<'a> Calls<'a> {
    // The same name can be read by the call and flow passes. Neither a
    // flow reference nor a package match supplies an implicit receiver.
    pub(in crate::edges) fn implicit_candidates(
        &self,
        from: Option<&Symbol>,
        name: &str,
    ) -> (bool, impl Fn(&Symbol) -> bool + '_) {
        let lang = self.source.language.as_str();
        let choice = if matches!(lang, "Swift" | "Kotlin")
            && resolver::formerly_filtered(name)
            && crate::next::use_family(lang)
        {
            self.implicit_lookup(from, name)
        } else {
            Lookup::Ordinary
        };
        let member = matches!(choice, Lookup::Members(_));
        (member, move |to| {
            if to.local || !matches!(to.kind.as_str(), "method" | "function") {
                return true;
            }
            match &choice {
                Lookup::Ordinary => true,
                Lookup::Members(group) => group.iter().any(|s| s.id == to.id),
                Lookup::Unknown => false,
                Lookup::Free => to.kind == "function" && self.implicit_visible(to, false),
            }
        })
    }

    fn implicit_visible(&self, to: &Symbol, inherited: bool) -> bool {
        let same_file = to.file_path == self.source.path;
        let swift = self.source.language == "Swift";
        let mut modifiers = to
            .signature
            .split_whitespace()
            .take_while(|w| !matches!(*w, "fun" | "func"));
        if modifiers.clone().any(|w| match w {
            "private" => inherited || !same_file,
            "fileprivate" => !same_file,
            _ => false,
        }) {
            return false;
        }
        if !swift || same_file || to.language != "Swift" {
            return true;
        }
        let target = self
            .type_imports
            .namespace(&to.file_path, to.source_start_byte);
        target == self.type_imports.namespace(&self.source.path, 0)
            || (!target.is_empty()
                && modifiers.any(|w| matches!(w, "open" | "public"))
                && self
                    .type_imports
                    .specs(&self.source.path)
                    .any(|s| s == target))
    }

    fn implicit_lookup(&self, from: Option<&Symbol>, name: &str) -> Lookup<'a> {
        let Some(caller) = from else {
            return Lookup::Free;
        };
        let swift = self.source.language == "Swift";
        let caller = if swift {
            self.swift_enclosing_method(caller)
        } else {
            caller
        };
        let owner = if let Some(receiver) = self.kotlin_implicit_owner(caller) {
            let Some(ty) = receiver else {
                return Lookup::Unknown;
            };
            Some(ty)
        } else if is_type(caller) {
            Some(caller)
        } else if let Some(owner) = self
            .source
            .symbols
            .iter()
            .find(|s| s.id == caller.container_id && is_type(s))
        {
            Some(owner)
        } else if swift && caller.kind == "method" {
            // An extension in a separate file keeps a qualified name but
            // has no enclosing type declaration in its own source span.
            let Some((ty, _)) = caller.qualified_name.rsplit_once('.') else {
                return Lookup::Unknown;
            };
            let mut owners = self
                .global
                .get(ty.rsplit('.').next().unwrap_or(ty))
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| {
                    is_type(s)
                        && s.language == "Swift"
                        && s.qualified_name == ty
                        && (caller.container_id.is_empty() || caller.container_id == s.id)
                        && self
                            .type_imports
                            .namespace(&s.file_path, s.source_start_byte)
                            == self
                                .type_imports
                                .namespace(&caller.file_path, caller.source_start_byte)
                });
            let (Some(only), None) = (owners.next(), owners.next()) else {
                return Lookup::Unknown;
            };
            Some(only)
        } else {
            None
        };
        let Some(owner) = owner else {
            return Lookup::Free;
        };
        // The generated data-class member has no declaration record.
        // It still shadows a top-level function, including in extensions.
        if !swift
            && name == "copy"
            && owner.kind == "class"
            && owner
                .signature
                .split_whitespace()
                .take_while(|w| *w != "class")
                .any(|w| w == "data")
        {
            return Lookup::Unknown;
        }
        let methods = self
            .global
            .get(name)
            .or_else(|| self.file.get(name))
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                s.language == caller.language
                    && s.kind == "method"
                    && !s.local
                    && (!swift || receivers::swift_static(caller) == receivers::swift_static(s))
            });
        let mut level = vec![owner];
        let mut seen = HashSet::new();
        for depth in 0..=32 {
            let mut selected = None;
            level.retain(|ty| seen.insert(ty.id.as_str()));
            for ty in &level {
                let members: Vec<_> = methods
                    .clone()
                    .filter(|s| {
                        self.implicit_visible(s, depth != 0)
                            && (s.container_id.as_str() == ty.id
                                || (swift
                                    && s.container_id.is_empty()
                                    && s.qualified_name
                                        .rsplit_once('.')
                                        .is_some_and(|(owner, _)| owner == ty.qualified_name)
                                    && self
                                        .type_imports
                                        .namespace(&s.file_path, s.source_start_byte)
                                        == self
                                            .type_imports
                                            .namespace(&ty.file_path, ty.source_start_byte)))
                    })
                    .collect();
                if !members.is_empty() && selected.replace(members).is_some() {
                    return Lookup::Unknown;
                }
            }
            // Only different owners compete here. Leave overloads of one
            // owner together for the ordinary argument and label policies.
            if let Some(members) = selected {
                return Lookup::Members(members);
            }
            let mut next = Vec::new();
            for ty in level {
                if let Some(index) = self.hierarchy {
                    let Some(bases) = index.implicit_bases(ty) else {
                        return Lookup::Unknown;
                    };
                    for base in bases {
                        // A shared ancestor is harmless unless it reaches itself.
                        if seen.contains(base.id.as_str()) {
                            if index.extends(&base.id, &base.id) {
                                return Lookup::Unknown;
                            }
                        } else {
                            next.push(base);
                        }
                    }
                } else {
                    // Fast mode has no hierarchy index. It can still prove a
                    // direct Kotlin superclass in this file, but cannot infer
                    // a free function by exhausting an inheritance chain.
                    if depth != 0 {
                        return Lookup::Unknown;
                    }
                    let bases = nominal::bases(ty);
                    if bases.is_empty() {
                        continue;
                    }
                    let [(spelling, Some(true))] = bases.as_slice() else {
                        return Lookup::Unknown;
                    };
                    let Some(base) = self.kotlin_local_superclass(ty, spelling) else {
                        return Lookup::Unknown;
                    };
                    next.push(base);
                }
            }
            if next.is_empty() {
                return Lookup::Free;
            }
            level = next;
        }
        Lookup::Unknown
    }
}
