use super::*;

impl<'a> Index<'a> {
    // Both hierarchy and call resolution consume the same parsed use
    // declarations, including multiline lists and inline declarations.
    pub(in crate::edges::full_calls) fn php_mixins(
        &self,
        owner: &str,
    ) -> impl Iterator<Item = (&str, Option<&'a Symbol>)> {
        self.declared
            .traits
            .get(owner)
            .and_then(Option::as_ref)
            .into_iter()
            .flatten()
            .map(|(name, choice)| {
                let target = match choice {
                    type_imports::Choice::Bound(t) => Some(*t),
                    _ => None,
                };
                (name.as_str(), target)
            })
    }

    // Follow each bound composition once. A diamond is safe, but a cycle,
    // conflicting use or oversized graph must not produce a partial winner.
    pub(in crate::edges::full_calls::receivers) fn php_traits(
        &self,
        owner: &str,
    ) -> Option<Vec<&'a Symbol>> {
        let Some(direct) = self.declared.traits.get(owner) else {
            return Some(vec![]);
        };
        let mut pending = vec![(owner, direct.as_ref()?.iter())];
        let mut seen = HashSet::new();
        let mut traits = Vec::new();
        while let Some((_, children)) = pending.last_mut() {
            let Some((_, binding)) = children.next() else {
                pending.pop();
                continue;
            };
            let t = match binding {
                type_imports::Choice::Bound(t) => *t,
                type_imports::Choice::Unconstrained => continue,
                type_imports::Choice::Blocked => return None,
            };
            if pending.iter().any(|(id, _)| *id == t.id) {
                return None;
            }
            if seen.insert(t.id.as_str()) {
                if seen.len() > 32 {
                    return None;
                }
                traits.push(t);
                if let Some(nested) = self.declared.traits.get(t.id.as_str()) {
                    pending.push((&t.id, nested.as_ref()?.iter()));
                }
            }
        }
        Some(traits)
    }

    // PHP precedence applies at each level: the class overrides its traits,
    // which override inherited methods. Never fall through a trait conflict.
    pub(in crate::edges::full_calls::receivers) fn php_lookup(
        &self,
        owner: &str,
        name: &str,
    ) -> Option<(&'a Symbol, bool)> {
        let mut owner = owner;
        // PHP compares method names without ASCII case. Check each owner
        // before moving up the hierarchy, even if a parent has an exact
        // spelling. Ambiguous recovery input must not fall through.
        let direct = |id: &str| {
            let Some(methods) = self.methods.get(id) else {
                return Some(None);
            };
            if let Some(method) = methods.get(name) {
                return Some(Some(*method));
            }
            let mut matches = methods
                .values()
                .copied()
                .filter(|method| method.name.eq_ignore_ascii_case(name));
            let first = matches.next();
            matches.next().is_none().then_some(first)
        };
        for depth in 0..32 {
            if let Some(method) = direct(owner)? {
                return Some((method, depth > 0));
            }
            let mut selected = None;
            for t in self.php_traits(owner)? {
                let Some(method) = direct(&t.id)? else {
                    continue;
                };
                if self.declared.php_requirements.contains(method.id.as_str()) {
                    continue;
                }
                if selected.replace(method).is_some() {
                    return None;
                }
            }
            if let Some(method) = selected {
                return Some((method, depth > 0));
            }
            owner = self.parent.get(owner)?;
        }
        None
    }
}
pub(super) fn php_trait_uses<'a>(
    imports: &type_imports::Index<'a>,
    file: &File,
    owner: &Symbol,
    uses: &[&str],
) -> Option<Vec<(String, type_imports::Choice<'a>)>> {
    let mut direct = Vec::new();
    for usage in uses {
        let masked = php_mask(usage);
        let names = re!(r"(?i)^\s*use\s+([\w\\,\s]+)[;{]").captures(&masked)?;
        for name in names[1].split(',') {
            let spelling = type_imports::php_path(name)?;
            let binding = imports.php_trait(file, owner.source_start_byte, &spelling);
            direct.push((spelling, binding));
        }
    }
    Some(direct)
}

#[test]
fn php_method_case_respects_receiver_and_trait_precedence() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "lookup.php".into(),
            id: "file:lookup.php".into(),
            language: "PHP".into(),
            content: br#"<?php
class Base {
    public static function item() {}
    public static function parse() {}
}
trait Formats {
    public static function Parse() {}
}
class Child extends Base {
    use Formats;
    public static function ITEM() {}
    public function local() { self::item(); }
    public function viaTrait() { self::parse(); }
    public function inherited() { parent::ItEm(); }
}
class Other {
    public static function Item() {}
    public function explicit() { Child::ItEm(); }
}"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut pairs = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && lines.contains_key(&r.from_id) && lines.contains_key(&r.to_id) {
                pairs.push((lines[&r.from_id], lines[&r.to_id]));
            }
        },
        None,
    );
    pairs.sort_unstable();
    assert_eq!(pairs, [(12, 11), (13, 7), (14, 3), (18, 11)]);
}
