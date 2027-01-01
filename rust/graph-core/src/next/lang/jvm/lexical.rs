use super::*;

// A Java method declaration with its modifiers. The modifier keywords are
// the `modifiers` node's unnamed tokens: its text outside the named
// children (annotations and comments).
pub(in crate::syntax) fn java_node(n: Node, out: &mut Scopes, source: &str) {
    if n.ty() != b"method_declaration" {
        return;
    }
    let mut modifiers = JavaModifiers::default();
    for m in n.children().into_iter().filter(|c| c.ty() == b"modifiers") {
        let mut at = m.start();
        let mut keywords = String::new();
        for named in m.children() {
            keywords.push_str(source.get(at..named.start()).unwrap_or_default());
            keywords.push(' ');
            at = named.end();
        }
        keywords.push_str(source.get(at..m.end()).unwrap_or_default());
        for keyword in keywords.split_whitespace() {
            match keyword {
                "static" => modifiers.is_static = true,
                "private" => modifiers.is_private = true,
                _ => {}
            }
        }
    }
    out.methods.push((n.start()..n.end(), modifiers));
}
