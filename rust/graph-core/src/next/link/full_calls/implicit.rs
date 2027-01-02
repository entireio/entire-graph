//! Member lookup precedes file proximity for an unqualified call. Only
//! spellings previously suppressed by the compatibility lists enter here.
use super::*;

#[derive(Clone, Copy)]
enum Lookup<'a> {
    Ordinary,
    Free,
    Member(&'a Symbol),
    Unknown,
}

impl<'a> Calls<'a> {
    pub(in crate::edges) fn implicit_candidates(
        &self,
        from: Option<&Symbol>,
        name: &str,
        qualified: bool,
    ) -> impl Fn(&Symbol) -> bool + Copy + '_ {
        let lang = self.source.language.as_str();
        let choice = if qualified
            || !matches!(lang, "Swift" | "Kotlin")
            || !resolver::formerly_filtered(name)
            || !crate::next::use_family(lang)
        {
            Lookup::Ordinary
        } else {
            self.implicit_lookup(from, name)
        };
        move |to| {
            if to.local || !matches!(to.kind.as_str(), "method" | "function") {
                return true;
            }
            match choice {
                Lookup::Ordinary => true,
                Lookup::Member(member) => member.id == to.id,
                Lookup::Unknown => false,
                Lookup::Free => to.kind == "function" && self.implicit_visible(to, false),
            }
        }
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
        let owner = if is_type(caller) {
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
        let candidates = self.global.get(name).or_else(|| self.file.get(name));
        let methods = candidates.into_iter().flatten().copied().filter(|s| {
            s.language == caller.language
                && s.kind == "method"
                && !s.local
                && (!swift || receivers::swift_static(caller) == receivers::swift_static(s))
        });
        let mut level = vec![owner];
        let mut seen = HashSet::new();
        for depth in 0..=32 {
            let mut matches = methods.clone().filter(|s| {
                self.implicit_visible(s, depth != 0)
                    && level.iter().any(|ty| {
                        s.container_id.as_str() == ty.id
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
                                        .namespace(&ty.file_path, ty.source_start_byte))
                    })
            });
            if let Some(member) = matches.next() {
                return if matches.next().is_none() {
                    Lookup::Member(member)
                } else {
                    Lookup::Unknown
                };
            }
            let mut next = Vec::new();
            for ty in level {
                if !seen.insert(ty.id.as_str()) {
                    return Lookup::Unknown;
                }
                if let Some(index) = self.hierarchy {
                    let Some(bases) = index.implicit_bases(ty) else {
                        return Lookup::Unknown;
                    };
                    next.extend(bases);
                } else if !nominal::bases(ty).is_empty() {
                    // Fast mode has no inheritance index.
                    return Lookup::Unknown;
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
