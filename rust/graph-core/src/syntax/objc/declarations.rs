//! Objective-C annotations can parse as attributes, ordinary declarators or
//! even selector keywords. Work from the grammar's tokens at declaration
//! boundaries, then let the same grammar validate the remaining declaration.
use super::method_selector;
use crate::syntax::{Declarations, Entity, Kind, Node, BODYLESS, LIMIT};
use std::collections::HashSet;
use std::ops::Range;

fn identifier(n: Node) -> bool {
    matches!(
        n.ty(),
        b"identifier" | b"type_identifier" | b"field_identifier"
    )
}

// Return the start of the balanced call just before a boundary. The
// grammar already groups some annotations, even in a tree with no errors.
fn call_before(tokens: &[Node], end: usize) -> Option<usize> {
    match tokens.get(end.checked_sub(1)?)?.ty() {
        b"availability_attribute_specifier" => return Some(end - 1),
        b")" => {}
        _ => return None,
    }
    let mut depth = 0;
    for i in (0..end).rev() {
        match tokens[i].ty() {
            b";" | b"{" | b"}" => break,
            b")" => depth += 1,
            b"(" => {
                depth -= 1;
                if depth == 0 {
                    let name = i.checked_sub(1)?;
                    return identifier(tokens[name]).then_some(name);
                }
            }
            _ => {}
        }
    }
    None
}

// Comments are absent from the token stream. Only other code on the
// same line disqualifies a bare region marker.
fn alone(tokens: &[Node], i: usize, src: &[u8]) -> bool {
    let n = tokens[i];
    identifier(n)
        && (i == 0 || src[tokens[i - 1].end()..n.start()].contains(&b'\n'))
        && (i + 1 == tokens.len() || src[n.end()..tokens[i + 1].start()].contains(&b'\n'))
}

pub(in crate::syntax) fn project(
    root: Node,
    src: &mut [u8],
    suffixes: &mut Vec<Range<usize>>,
) -> bool {
    if !src.contains(&b'@') {
        return false;
    }
    let mut tokens = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.start() == n.end() || n.ty() == b"comment" {
            continue;
        }
        // Keep literal contents and executable code opaque.
        let children = match n.ty() {
            // A forward declaration has no member scope or matching @end.
            b"protocol_forward_declaration" => vec![],
            b"compound_statement" | b"string_literal" | b"char_literal" | b"preproc_arg" => vec![],
            // Keep a block declarator and its parameter list together.
            // An ordinary annotation call has no parenthesized declarator.
            b"function_declarator"
                if !n.has_error()
                    && n.children()
                        .iter()
                        .any(|d| d.ty() == b"parenthesized_declarator") =>
            {
                vec![]
            }
            b"availability_attribute_specifier"
                if !n.has_error() && n.text(src).ends_with(b")") =>
            {
                vec![]
            }
            _ => n.all_children(),
        };
        if children.is_empty() {
            tokens.push(n);
        } else {
            stack.extend(children.into_iter().rev());
        }
    }

    let mut spans = Vec::new();
    let mut directives = Vec::new();
    let mut region = None;
    let mut interface = false;
    let mut member = false;
    for (i, &n) in tokens.iter().enumerate() {
        let mut ty = n.ty();
        // During recovery the grammar can split @interface into two leaves.
        if ty == b"@" {
            if let Some(word) = tokens.get(i + 1).filter(|w| w.start() == n.end()) {
                ty = &src[n.start()..word.end()];
            }
        }
        match ty {
            b"@interface" | b"@protocol" | b"@implementation" => {
                interface = ty != b"@implementation";
                member = false;
                let mut start = i;
                while let Some(name) = call_before(&tokens, start) {
                    if !interface {
                        break;
                    }
                    spans.push(tokens[name].start()..tokens[start - 1].end());
                    start = name;
                }
                if start > 0 && alone(&tokens, start - 1, src) {
                    region = Some(tokens[start - 1]);
                }
            }
            b"@end" => {
                interface = false;
                let next = i + if n.ty() == b"@" { 2 } else { 1 };
                if let (Some(open), Some(&close)) = (region, tokens.get(next)) {
                    if alone(&tokens, next, src) {
                        spans.push(open.start()..open.end());
                        spans.push(close.start()..close.end());
                        region = None;
                    }
                }
            }
            // The grammar reads #ifdef branches as C statements even inside
            // interfaces. Use its #if member grammar for both branches. We
            // never evaluate the condition or change the original signature.
            b"#ifdef" | b"#ifndef" if interface => directives.push((n, b"#if".as_slice())),
            b"#elifdef" | b"#elifndef" if interface => directives.push((n, b"#elif".as_slice())),
            b"-" | b"+" | b"@property" if interface => member = true,
            b";" if interface && member => {
                member = false;
                let mut start = i;
                while let Some(name) = call_before(&tokens, start) {
                    start = name;
                }
                // A suffix may follow the member name, a block property's
                // parameter list or the ellipsis of a variadic method.
                if start < i
                    && start > 0
                    && (identifier(tokens[start - 1])
                        || matches!(tokens[start - 1].ty(), b"function_declarator" | b"..."))
                {
                    suffixes.push(tokens[start].start()..tokens[i - 1].end());
                }
            }
            _ => {}
        }
    }
    for (n, keyword) in &directives {
        let bytes = &mut src[n.start()..n.end()];
        bytes.fill(b' ');
        bytes[..keyword.len()].copy_from_slice(keyword);
    }
    for span in spans.iter().chain(suffixes.iter()) {
        for byte in &mut src[span.clone()] {
            if !matches!(*byte, b'\r' | b'\n') {
                *byte = b' ';
            }
        }
    }
    !spans.is_empty() || !suffixes.is_empty() || !directives.is_empty()
}

// Keep the existing definition when the same file also declares a method.
// Class and instance selectors occupy distinct namespaces.
pub(in crate::syntax) fn members(out: &mut Declarations, src: &[u8]) -> bool {
    if !out
        .rows
        .iter()
        .any(|r| matches!(r.node.ty(), b"class_interface" | b"protocol_declaration"))
    {
        return true;
    }
    let definitions: HashSet<_> = out
        .rows
        .iter()
        .filter(|r| r.node.ty() == b"method_definition")
        .map(|r| {
            (
                out.names[r.name..r.name + r.len].to_vec(),
                src[r.node.start()],
            )
        })
        .collect();
    let mut complete = true;
    for i in 0..out.rows.len() {
        let row = &out.rows[i];
        let owner = row.node;
        if !matches!(owner.ty(), b"class_interface" | b"protocol_declaration") {
            continue;
        }
        let mut stack = owner.children();
        while let Some(n) = stack.pop() {
            let (kind, name, flags) = match n.ty() {
                b"qualified_protocol_interface_declaration"
                | b"preproc_if"
                | b"preproc_ifdef"
                | b"preproc_elif"
                | b"preproc_elifdef"
                | b"preproc_else" => {
                    stack.extend(n.children());
                    continue;
                }
                b"method_declaration" if !n.has_error() => {
                    (Kind::Method, method_selector(n, src), BODYLESS)
                }
                b"property_declaration" if !n.has_error() => {
                    let name = n
                        .children()
                        .into_iter()
                        .find(|c| c.ty() == b"struct_declaration")
                        .and_then(|d| {
                            d.children()
                                .into_iter()
                                .find(|c| c.ty() == b"struct_declarator")
                        })
                        .map(|d| d.first_name(src, LIMIT))
                        .unwrap_or_default();
                    (Kind::Field, name.to_vec(), 0)
                }
                _ => continue,
            };
            if name.is_empty() {
                complete = false;
                continue;
            }
            if kind == Kind::Method
                && owner.ty() == b"class_interface"
                && definitions
                    .contains(&([out.scope(Some(i)), b".", &name].concat(), src[n.start()]))
            {
                continue;
            }
            out.emit(n, kind, Some(i), &name, flags);
        }
    }
    complete
}

// Suffixes are recorded in source order. Omit only their ranges and the
// separating whitespace, preserving other members and preprocessor text.
pub(in crate::syntax) fn signature(
    n: Node,
    e: &mut Entity,
    src: &[u8],
    masked: &[u8],
    suffixes: &[Range<usize>],
) {
    match n.ty() {
        b"method_declaration" | b"property_declaration" => e.signature = n.signature(masked),
        b"class_interface" | b"protocol_declaration" => {
            let mut at = n.start();
            let end = n.header_end(src);
            let mut text = Vec::new();
            for suffix in &suffixes[suffixes.partition_point(|s| s.start < at)..] {
                if suffix.end > end {
                    break;
                }
                text.extend_from_slice(src[at..suffix.start].trim_ascii_end());
                at = suffix.end;
            }
            if at != n.start() {
                text.extend_from_slice(&src[at..end]);
                e.signature = crate::syntax::normalize(&String::from_utf8_lossy(&text));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use crate::syntax::parse;

    fn assert_same_declarations(plain: &str, annotated: &str, names: &[&str]) {
        let collect = |src: &str| {
            let parsed = parse("Thing.h", "Objective-C", src.as_bytes());
            assert!(parsed.failures.is_empty(), "{parsed:?}");
            parsed
                .entities
                .into_iter()
                .map(|e| (e.kind, e.name, e.signature))
                .collect::<Vec<_>>()
        };
        let expected = collect(plain);
        assert_eq!(
            expected
                .iter()
                .map(|(_, name, _)| name.as_str())
                .collect::<Vec<_>>(),
            names
        );
        assert_eq!(collect(annotated), expected);
    }

    #[test]
    fn commented_region_markers_preserve_declarations() {
        let plain = "@interface Example\n- (int)amount;\n@end\n";
        for (open, close) in [
            ("scope_open // scope", "scope_close // end"),
            (
                "scope_open /* scope */",
                "/* comment */ scope_close /* end */",
            ),
        ] {
            let annotated =
                format!("{open}\n@interface Example\n- (int)amount META(tag);\n@end\n{close}\n");
            assert_same_declarations(plain, &annotated, &["Example", "Example.amount"]);
        }

        // A comment does not make other code on the marker line disappear.
        for (open, close) in [
            ("int x; /* comment */ scope_open", "scope_close"),
            ("scope_open", "scope_close /* comment */ int x;"),
        ] {
            let src = format!("{open}\n{plain}{close}\n");
            let parsed = parse("Thing.h", "Objective-C", src.as_bytes());
            assert!(!parsed.failures.is_empty(), "{src}: {parsed:?}");
        }
    }

    #[test]
    fn annotations_preserve_block_properties_and_variadic_methods() {
        for (declaration, name) in [
            ("@property (copy) void (^handler)(int)", "Action.handler"),
            ("- (void)log:(id)format, ...", "Action.log:"),
        ] {
            let plain = format!("@interface Action\n{declaration};\n@end\n");
            let annotated = format!("@interface Action\n{declaration} META(tag);\n@end\n");
            assert_same_declarations(&plain, &annotated, &["Action", name]);
        }
    }

    #[test]
    fn annotations_preserve_the_member_and_its_selector() {
        let plain = "@protocol Reader\n@required\n- (int)read:(int)x to:(int)y;\n@end\n@interface Thing\n@property (copy) NSString *title;\n- (int)value;\n@end\n";
        let annotated = "begin_region\nexpose(Reader)\n@protocol Reader\n@required\n- (int)read:(int)x to:(int)y rename(read(_:to:));\n@end\nNS_SWIFT_NAME(Thing)\n@interface Thing\n@property (copy) NSString *title renamed(display);\n- (int)value NS_SWIFT_NAME(value());\n@end\nend_region\n";
        assert_same_declarations(
            plain,
            annotated,
            &[
                "Reader",
                "Reader.read:to:",
                "Thing",
                "Thing.title",
                "Thing.value",
            ],
        );

        let exact = parse("Thing.h", "Objective-C", b"NS_ASSUME_NONNULL_BEGIN\nNS_SWIFT_NAME(Thing)\n@interface Thing\n- (int)value NS_SWIFT_NAME(value());\n@end\nNS_ASSUME_NONNULL_END\n");
        assert!(exact.failures.is_empty(), "{exact:?}");
        assert_eq!(exact.entities.len(), 2);
        assert_eq!(exact.entities[1].name, "Thing.value");
        assert_eq!(exact.entities[1].start_line, 4);
    }

    #[test]
    fn conditional_members_keep_their_owner_and_directives() {
        let src = b"@interface Thing
#if TARGET_OS_IOS
- (void)bar;
#elif FEATURE
- (int)more;
#else
@property int count;
#endif
@end
@protocol Reader
@required
#ifdef FEATURE
- (int)read NS_SWIFT_NAME(read());
#else
@property int fallback;
#endif
@end
";
        let parsed = parse("Thing.h", "Objective-C", src);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        let names: Vec<_> = parsed.entities.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Thing",
                "Thing.bar",
                "Thing.more",
                "Thing.count",
                "Reader",
                "Reader.read",
                "Reader.fallback"
            ]
        );
        assert!(parsed.entities[4]
            .signature
            .contains("#ifdef FEATURE - (int)read;"));
    }

    #[test]
    fn annotation_cleanup_preserves_other_semicolons() {
        for owner in ["@interface", "@protocol"] {
            let src = format!(
                "{owner} Thing\n- (void)untouched ;\n- (int)value renamed(value());\n@end\n"
            );
            let parsed = parse("Thing.h", "Objective-C", src.as_bytes());
            assert!(parsed.failures.is_empty(), "{parsed:?}");
            assert_eq!(
                parsed.entities[0].signature,
                format!("{owner} Thing - (void)untouched ; - (int)value; @end")
            );
        }
    }

    #[test]
    fn region_markers_span_interfaces_without_opening_a_forward_protocol() {
        let parsed = parse("Thing.h", "Objective-C", b"begin_scope\n@interface One\n- (int)first;\n@end\n@interface Two\n- (int)second;\n@end\nend_scope\n");
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        let names: Vec<_> = parsed.entities.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["One", "One.first", "Two", "Two.second"]);

        // The C initializer is malformed. Treating it as a method would
        // silently hide the trailing call and make it look valid.
        let forward = parse(
            "Thing.h",
            "Objective-C",
            b"@protocol Reader;\nint x = -foo ATTR(value);\n",
        );
        assert!(!forward.failures.is_empty(), "{forward:?}");
        let lone = parse(
            "Thing.h",
            "Objective-C",
            b"@interface Thing\n@end\nunpaired\n",
        );
        assert!(!lone.failures.is_empty(), "{lone:?}");
    }

    #[test]
    fn unnamed_property_on_a_clean_tree_reports_the_member_failure() {
        // The grammar accepts an unnamed bitfield as a struct declarator.
        let parsed = parse(
            "Thing.h",
            "Objective-C",
            b"@interface Thing\n@property int : 3;\n@end\n",
        );
        assert_eq!(parsed.failures.len(), 1, "{parsed:?}");
        assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(
            parsed.failures[0].detail,
            "unreadable Objective-C member declaration"
        );
        assert_eq!(parsed.entities.len(), 1);
        assert_eq!(parsed.entities[0].name, "Thing");
    }

    #[test]
    fn broken_members_are_partial_and_macro_arguments_are_not_declarations() {
        for bad in [
            "- (int)broken:(int);",
            "@property int;",
            "- (int)broken ALIAS(unclosed(;",
        ] {
            let src = format!("@interface Thing\n{bad}\n@end\n");
            let parsed = parse("Thing.h", "Objective-C", src.as_bytes());
            assert!(!parsed.failures.is_empty(), "{src}: {parsed:?}");
            assert!(
                !parsed
                    .entities
                    .iter()
                    .any(|e| matches!(e.kind.as_str(), "method" | "field")),
                "{parsed:?}"
            );
        }
    }

    #[test]
    fn declarations_keep_distinct_sides_and_leave_bodies_and_literals_alone() {
        let parsed = parse(
            "Thing.m",
            "Objective-C",
            br#"@interface Thing
+ (int)value;
- (int)value;
@property (copy) void (^block)(int);
@end
@implementation Thing
- (int)value { log("@interface Fake"); return other(1); }
@end
"#,
        );
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        assert_eq!(
            parsed
                .entities
                .iter()
                .filter(|e| e.name == "Thing.value")
                .count(),
            2
        );
        assert!(parsed.entities.iter().any(|e| e.name == "Thing.block"));
        assert!(!parsed.entities.iter().any(|e| e.name == "Fake"));
    }
}
