use super::{Extent, Names, Rules};

pub(super) fn rules(_: &str) -> Rules {
    Rules {
        extent: Extent::Bytes,
        names: Names::Scala,
        methods: true,
        ..Rules::default()
    }
}

use crate::edges::{resolver, scip};
use std::collections::HashSet;
impl crate::edges::Calls<'_> {
    pub(in crate::edges) fn scala_names<'a>(
        &self,
        block: &'a str,
        offset: usize,
        consumed: Option<&HashSet<usize>>,
        mut tokens: Option<&mut scip::Tokens>,
    ) -> std::collections::BTreeMap<&'a str, bool> {
        let mut names = std::collections::BTreeMap::new();
        let crate::syntax::call_sites::Exclusions::ScalaCalls(facts) = &self.source.call_exclusions
        else {
            return names;
        };
        let calls = &facts.direct;
        let first = calls.partition_point(|call| call.name.start < offset);
        for call in &calls[first..] {
            let site = &call.name;
            if site.end > offset + block.len() {
                break;
            }
            if consumed.is_some_and(|sites| sites.contains(&site.start)) {
                continue;
            }
            let start = site.start - offset;
            // The file-level block has its declarations blanked in place.
            let Some(name) = block.get(start..site.end - offset) else {
                continue;
            };
            if self.source.content.get(site.clone()) != Some(name.as_bytes())
                || (!crate::next::use_family("Scala") && resolver::formerly_filtered(name))
            {
                continue;
            }
            // Like a callback, an infix operator can target a method but
            // cannot instantiate a same-named type. Keep ordinary calls
            // eligible even when both forms occur in the same block.
            if call.infix {
                if let Some(tokens) = tokens.as_deref_mut() {
                    tokens.push_callback(name, start);
                }
                names.entry(name).or_insert(true);
            } else {
                if let Some(tokens) = tokens.as_deref_mut() {
                    tokens.push(name, start);
                }
                names.insert(name, false);
            }
        }
        names
    }
}
