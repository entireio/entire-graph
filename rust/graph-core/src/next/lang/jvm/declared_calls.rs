use super::*;

impl<'a> Declarations<'a> {
    pub(super) fn java_declarations(&mut self, file: &'a File) {
        self.java.index_java(file);
        if !file.symbols.iter().any(|s| s.kind == "enum") {
            return;
        }
        let source = crate::edges::edge_source(file);
        for (s, text) in declaration_texts(file, &source) {
            if s.kind != "enum" {
                continue;
            }
            let masked = resolver::masked(text);
            let Some((_, body)) = masked.split_once('{') else {
                continue;
            };
            let mut body = body.split(';').next().unwrap_or_default();
            while let Some(name) = re!(r"^\s*([A-Za-z_$][\w$]*)").captures(body) {
                self.constants
                    .entry(&s.id)
                    .or_default()
                    .insert(name[1].into());
                let Some(comma) = routes::delimiter(body, ',') else {
                    break;
                };
                body = &body[comma + 1..];
            }
        }
    }
}
