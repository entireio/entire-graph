//! Recovery between the Objective-C and C++ views of a mixed source file.
use super::{blank, Node};
use regex::bytes::Regex;
use std::sync::LazyLock;

// A C++ helper inside @implementation can have default arguments. The
// Objective-C grammar can lose all subsequent methods at that '=' token.
// Keep default literals out of the Objective-C view only. The C++ pass
// parses and checks the complete function restored by project().
pub(super) fn parameter_default(n: Node, view: &mut [u8]) {
    if n.has_error() || n.field(b"declarator").is_none() {
        return;
    }
    let Some(default) = n.field(b"default_value").filter(|value| {
        matches!(
            value.ty(),
            b"identifier" | b"true" | b"false" | b"number_literal" | b"null"
        )
    }) else {
        return;
    };
    let Some(function) = n
        .parent()
        .filter(|p| p.ty() == b"parameter_list")
        .and_then(|p| p.parent())
        .filter(|p| p.ty() == b"function_declarator")
    else {
        return;
    };
    let Some(mut owner) = function.parent() else {
        return;
    };
    if owner.ty() == b"pointer_declarator" {
        let Some(parent) = owner.parent() else {
            return;
        };
        owner = parent;
    }
    if owner.ty() != b"function_definition" {
        return;
    }
    if let Some(eq) = n
        .all_children()
        .iter()
        .find(|c| c.ty() == b"=" && c.end() <= default.start())
    {
        blank(&mut view[eq.start()..default.end()]);
    }
}

// A C++ range loop can prevent the Objective-C grammar from recognizing
// the enclosing @implementation. Give just its header a neutral spelling
// in that view. The C++ projection restores the original compound statement,
// including the real binding and condition, and checks the original syntax.
// Keep expressions, message sends and destructuring out of this recovery.
pub(super) fn range_loops(src: &[u8], objc: &mut [u8]) {
    static RANGE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?-u)\bfor\s*\(\s*((?:const\s+)?auto\b\s*&{0,2}\s*[a-zA-Z_]\w*\s*:\s*[a-zA-Z_]\w*)\s*\)").ok()
    });
    let Some(pattern) = RANGE.as_ref().filter(|pattern| pattern.is_match(src)) else {
        return;
    };
    let code = crate::c::header_code(src);
    for captures in pattern.captures_iter(&code) {
        let Some(header) = captures.get(1) else {
            continue;
        };
        let span = header.range();
        if code[span.clone()] != src[span.clone()] {
            continue;
        }
        let header = &mut objc[span];
        blank(header);
        header[..2].copy_from_slice(b";;");
    }
}

// A semicolon after an inline member function definition is a legal empty
// member declaration. The bundled C++ grammar sometimes marks only that
// token as ERROR. Reparse with the token blanked so every other syntax error
// still contributes to the final diagnostic.
pub(super) fn member_semicolons(root: Node, view: &mut [u8]) -> bool {
    if !root.has_error() {
        return false;
    }
    let mut changed = false;
    let mut todo = vec![root];
    while let Some(n) = todo.pop() {
        let children = n.children();
        if n.ty() == b"field_declaration_list" {
            for pair in children.windows(2) {
                let (method, extra) = (pair[0], pair[1]);
                if extra.ty() == b"ERROR"
                    && extra.text(view) == b";"
                    && method.ty() == b"function_definition"
                    && !method.has_error()
                    && method
                        .field(b"body")
                        .is_some_and(|b| b.ty() == b"compound_statement")
                {
                    view[extra.start()] = b' ';
                    changed = true;
                }
            }
        }
        todo.extend(children.into_iter().filter(|child| child.has_error()));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::super::{parse_view, File};

    #[test]
    fn objc_cpp_keeps_long_class_receivers_in_nested_messages() {
        let src = b"@implementation Example
- (void)run { [[LongClassName sharedInstance] begin]; }
@end";
        let file = File {
            path: "Example.mm".into(),
            language: "Objective-C++".into(),
            content: src.to_vec(),
            ..File::default()
        };
        let parsed = parse_view(&file, true);
        assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
        let facts = parsed.objcpp.expect("native facts");
        assert!(facts.objc.sends.iter().any(|s|
            s.selector=="sharedInstance" && matches!(&s.receiver, crate::syntax::objc::Receiver::Name(n) if n=="LongClassName")
        ));
    }

    #[test]
    fn objc_cpp_keeps_native_helpers_with_default_arguments() {
        let src = b"__attribute__((objc_root_class))
@interface Recorder
@end
@implementation Recorder
static int sample(int base, bool add = false) {
    return add ? base + 1 : base;
}
- (int)first { return sample(2); }
- (int)second { return sample(3, true); }
@end";
        let f = File {
            path: "Recorder.mm".into(),
            language: "Objective-C++".into(),
            content: src.to_vec(),
            ..File::default()
        };
        let parsed = parse_view(&f, true);
        assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
        let symbols = crate::symbols::records("local/test", &f, parsed.entities);
        for name in ["sample", "Recorder.first", "Recorder.second"] {
            assert!(symbols.iter().any(|s| s.qualified_name == name), "{name}");
        }
        assert_eq!(
            parsed
                .objcpp
                .as_ref()
                .expect("facts")
                .calls
                .iter()
                .filter(|c| c.name == "sample")
                .count(),
            2
        );
        let bad = File {
            content: String::from_utf8_lossy(src)
                .replace("add = false", "add = ")
                .into_bytes(),
            ..f
        };
        assert!(parse_view(&bad, true)
            .failures
            .iter()
            .any(|d| d.code == "E_PARSE_ERROR"));
    }

    #[test]
    fn objc_cpp_keeps_methods_around_a_cpp_range_loop() {
        let source = b"#include <vector>
__attribute__((objc_root_class))
@interface Counter
@end
@implementation Counter
- (void)first {
  class Local { public: virtual ~Local() {}; };
  std::vector<int> values = {1, 2};
  for (auto n : values) (void)n;
}
- (void)second { [self first]; }
@end";
        let file = File {
            path: "counter.mm".into(),
            language: "Objective-C++".into(),
            content: source.to_vec(),
            ..File::default()
        };
        let parsed = parse_view(&file, true);
        assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
        let symbols = crate::symbols::records("local/test", &file, parsed.entities);
        for name in ["Counter.first", "Counter.second"] {
            assert!(
                symbols
                    .iter()
                    .any(|s| s.qualified_name == name && !s.container_id.is_empty()),
                "{name}"
            );
        }
        let broken = File {
            content: String::from_utf8_lossy(source)
                .replace("virtual ~Local() {}", "virtual ~Local() { return =; }")
                .into_bytes(),
            ..file
        };
        assert!(parse_view(&broken, true)
            .failures
            .iter()
            .any(|f| f.code == "E_PARSE_ERROR"));
    }
}
