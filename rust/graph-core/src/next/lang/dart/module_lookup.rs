use super::*;
impl<'a> Modules<'a> {
    pub(super) fn index_dart_package(&mut self, path: &'a str, content: &'a [u8]) {
        if path == "pubspec.yaml" || path.ends_with("/pubspec.yaml") {
            // A nested pubspec starts a new package even if its name
            // cannot be read. Never fall through to the parent's lib/.
            let name = std::str::from_utf8(content)
                .ok()
                .and_then(|text| {
                    re!(r#"(?m)^name:[ \t]*['"]?([a-zA-Z_][a-zA-Z_0-9]*)['"]?[ \t]*(?:#.*)?\r?$"#)
                        .captures(text)?
                        .get(1)
                        .map(|v| v.as_str())
                })
                .unwrap_or("");
            self.pubspecs.insert(directory(path), name);
        }
    }
}
