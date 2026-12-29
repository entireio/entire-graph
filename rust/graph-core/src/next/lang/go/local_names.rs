use super::*;

/// The package a Go file's `package` clause names, read from its tree:
/// None when the parse runs out of `timeout_us`, Some(None) when the file
/// names no package.
pub(crate) fn go_package(file: &File, timeout_us: Option<u64>) -> Option<Option<String>> {
    if file.language != "Go" {
        return Some(None);
    }
    let tree = super::tree(file, timeout_us)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let name = root
        .children()
        .into_iter()
        .find(|n| n.ty() == b"package_clause")
        .and_then(|clause| clause.children().into_iter().next())
        .and_then(|name| std::str::from_utf8(name.text(&file.content)).ok())
        .map(str::to_owned);
    Some(name)
}
