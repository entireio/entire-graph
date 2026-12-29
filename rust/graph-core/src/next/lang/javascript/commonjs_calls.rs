use super::*;

pub(super) fn js_receiver_calls() -> &'static crate::next::pattern::Regex {
    re!(r"([\w$]+)\s*\??\.\s*([\w$]+)\s*(?:<[^>\n;{}()]*>)?\s*(?:\?\.\s*)?\(")
}

impl<'a> Calls<'a> {
    pub(super) fn commonjs_visible(&self, name: &str, pos: usize) -> bool {
        !matches!(self.source.language.as_str(), "JavaScript" | "TypeScript")
            || self
                .js
                .get(self.source.path.as_str())
                .is_some_and(|scan| scan.require_visible(name, pos))
    }

    pub(in crate::edges::full_calls) fn commonjs_top_level(
        &self,
        idx: &Index<'a>,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        if !self.bindings.keys().any(|name| {
            self.commonjs_object(idx, name)
                .is_some_and(|methods| !methods.is_empty())
        }) {
            return;
        }
        let source = resolver::masked(block);
        let file = Symbol {
            id: self.source.id.clone(),
            ..Default::default()
        };
        for c in js_receiver_calls().captures_iter(&source) {
            let (Some(receiver), Some(member)) = (c.get(1), c.get(2)) else {
                continue;
            };
            let Some(to) = self
                .commonjs_object(idx, receiver.as_str())
                .and_then(|m| m.get(&c[2]))
            else {
                continue;
            };
            if selector_prefix(&source[..receiver.start()])
                || !self.commonjs_visible(receiver.as_str(), receiver.start())
            {
                continue;
            }
            let mut r = resolved_call(
                &file,
                to,
                0.84,
                "receiver call resolved through imported module path",
                "module",
                "import_resolved",
            );
            self.call_site(&mut r, None, &format!("{}.{}", &c[1], &c[2]));
            if let Some(output) = self.sites {
                output.token(&r, &c[2], member.start());
            }
            emit(r);
        }
    }
}

impl Calls<'_> {
    // A property annotation consumes the site even if the type is unknown.
    // Treating it as a local or a namespace would invent a second target.
    pub(super) fn script_property<'s, 'b>(
        &'s self,
        idx: &'s Index<'_>,
        from: &Symbol,
        c: &regex::Captures<'b>,
        offset: usize,
        property_calls: &mut Vec<(Site<'b>, &'s str)>,
    ) -> bool {
        let Some(raw) = c.get(1) else {
            return false;
        };
        let scan = self.js.get(from.file_path.as_str());
        if let Some(ty) = scan.and_then(|s| {
            s.property_types
                .at(offset + raw.start(), raw.as_str(), &idx.parent)
        }) {
            use crate::syntax::js_scopes::PropertyType;
            let (Some(method), Some(call)) = (c.get(2), c.get(0)) else {
                return true;
            };
            let method = method.as_str();
            let ty = match ty {
                Some(PropertyType::Intersection { base, members }) => {
                    if members.iter().any(|key| key == method) {
                        return true;
                    }
                    base.as_str()
                }
                Some(PropertyType::Named(name)) => name.as_str(),
                Some(PropertyType::Factory(name)) => {
                    let Some([ty]) = idx
                        .returns
                        .get(from.file_path.as_str())
                        .and_then(|map| map.get(name.as_str()))
                        .map(Vec::as_slice)
                    else {
                        return true;
                    };
                    ty.as_str()
                }
                None => return true,
            };
            property_calls.push((
                Site {
                    receiver: raw.as_str(),
                    method,
                    arg_open: Some(call.end() - 1),
                    resolved: false,
                },
                ty,
            ));
            return true;
        }
        raw.as_str() == "this"
            && scan.is_some_and(|s| s.dynamic_this.contains(&(offset + raw.start())))
    }
}
