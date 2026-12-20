//! A sibling import in Dart need not bind a local name. When multiple
//! packages define the same class, select only a unique directory match.
use super::*;
pub(super) fn sibling<'a>(
    path: &str,
    candidates: impl Iterator<Item = &'a Symbol>,
) -> Option<&'a Symbol> {
    let dir = directory(path);
    let mut matches = candidates
        .filter(|s| (s.kind == "function" || is_type(s)) && directory(&s.file_path) == dir);
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_unique_directory_function_or_constructor_can_win() {
        let symbol = |kind: &str, path: &str| Symbol {
            kind: kind.into(),
            file_path: path.into(),
            ..Default::default()
        };
        let target = symbol("class", "lib/src/request.dart");
        let external = symbol("class", "other/lib/src/request.dart");
        let method = symbol("method", "lib/src/other.dart");
        let caller = "lib/src/client.dart";
        assert_eq!(
            sibling(caller, [&target, &external, &method].into_iter())
                .unwrap()
                .file_path,
            target.file_path
        );
        let conflict = symbol("function", "lib/src/other.dart");
        assert!(sibling(caller, [&target, &conflict].into_iter()).is_none());
    }
}
