use super::receivers::Hit;
use super::*;

// The provider has separate passes for Type().M() and factory().M() and
// their two- and three-method extensions. Match independently to retain the
// evidence order (and the provider's intentionally shallow argument scanner).
fn chains<'a>(text: &'a str, depth: usize, constructor: bool) -> Vec<Vec<&'a str>> {
    static PATTERNS: std::sync::LazyLock<Vec<crate::next::pattern::Regex>> =
        std::sync::LazyLock::new(|| {
            let mut patterns = Vec::new();
            for start in [r"\b([A-Z]\w*)", r"\b([A-Za-z_$][\w$]*)"] {
                let mut pattern = start.to_string();
                for _ in 0..3 {
                    pattern.push_str(r"\s*\((?u:[^)]*)\)\s*(?:->|\.)\s*([A-Za-z_]\w*)");
                    patterns.push(crate::next::pattern::Regex::new(
                        &crate::unicode::go_pattern(&format!(r"{pattern}\s*\(")),
                    ));
                }
            }
            patterns
        });
    let mut seen = HashSet::new();
    PATTERNS[depth - 1 + if constructor { 0 } else { 3 }]
        .captures_iter(text)
        .filter_map(|cap| {
            let parts: Vec<_> = cap.iter().skip(1).flatten().map(|m| m.as_str()).collect();
            if !constructor && (parts[0] == "new" || parts[0].starts_with(char::is_uppercase)) {
                return None;
            }
            seen.insert(parts.clone()).then_some(parts)
        })
        .collect()
}
impl<'a> Index<'a> {
    pub(super) fn returns(&self, name: &str, file: &str, package: bool) -> Vec<&'a str> {
        let mut result = Vec::new();
        let fields = self.function_fields.get(name).into_iter().flatten();
        for s in self.named(name).iter().chain(fields).copied().filter(|s| {
            !is_type(s)
                && if package {
                    directory(&s.file_path) == directory(file)
                } else {
                    s.file_path == file
                }
        }) {
            for name in signature::returns(s) {
                // Preserve the first referenced return type even if it is
                // unknown. A later one cannot silently take its position.
                result.push(
                    self.names
                        .get_key_value(name.as_str())
                        .map_or("", |(n, _)| *n),
                );
            }
        }
        result
    }
    fn first_method(&self, ty: &str, name: &str) -> Option<&'a Symbol> {
        let target = self.named(ty).iter().copied().find(|s| is_type(s))?;
        self.method(&target.id, name)
    }
    pub(super) fn chains(&self, from: &Symbol, masked: &str, hits: &mut Vec<Hit<'a>>) {
        if !re!(r"\)\s*(?:->|\.)").is_match(masked) {
            return;
        }
        let deep_ctor = chains(masked, 3, true);
        let deep_return = chains(masked, 3, false);
        let suffixes: HashSet<_> = deep_ctor
            .iter()
            .chain(&deep_return)
            .map(|p| (p[2], p[3]))
            .collect();
        for (calls, constructor, confidence, reason) in [
            (
                chains(masked, 1, true),
                true,
                0.8,
                "method call resolved via chained constructor type",
            ),
            (
                chains(masked, 1, false),
                false,
                0.78,
                "method call resolved via returned receiver type",
            ),
            (
                chains(masked, 2, true),
                true,
                0.74,
                "method call resolved via chained constructor-return type",
            ),
            (
                deep_ctor,
                true,
                0.71,
                "method call resolved via deep chained constructor-return type",
            ),
            (
                chains(masked, 2, false),
                false,
                0.73,
                "method call resolved via chained returned receiver type",
            ),
            (
                deep_return,
                false,
                0.7,
                "method call resolved via deep chained returned receiver type",
            ),
        ] {
            for path in calls {
                let Some(last) = path.last() else { continue };
                if !constructor && path.len() == 2 && suffixes.contains(&(path[0], path[1])) {
                    continue;
                }
                let mut types = if constructor {
                    vec![path[0]]
                } else {
                    self.returns(path[0], &from.file_path, false)
                };
                if !constructor && types.is_empty() && path.len() == 2 {
                    types = self.returns(path[0], &from.file_path, true);
                }
                for method in &path[1..path.len() - 1] {
                    types = types
                        .iter()
                        .filter_map(|ty| self.first_method(ty, method))
                        .flat_map(|m| self.returns(&m.name, &m.file_path, false))
                        .collect();
                }
                if let Some(to) = types
                    .iter()
                    .filter_map(|ty| self.first_method(ty, last))
                    .find(|to| to.id != from.id)
                {
                    hits.push(Hit {
                        to,
                        confidence,
                        reason,
                        resolution: "type_inferred",
                        detail: path.join("()."),
                    });
                }
            }
        }
    }
}
