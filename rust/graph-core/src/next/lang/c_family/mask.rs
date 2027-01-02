//! Preserve byte positions when replacing annotations, preprocessor branches,
//! declaration macros and type-argument macros unsupported by the grammar.
use crate::next::pattern::bytes::Regex;
use std::sync::LazyLock;
macro_rules! pattern {
    ($id:ident, $pat:literal) => {
        static $id: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!("(?-u)", $pat)));
    };
}
pattern!(
    CONTROL_ITERATOR_MACRO,
    r#"^(?:(?:TAILQ|STAILQ|LIST|SLIST|RB|SPLAY)_(?:FOREACH|FOREACH_SAFE|FOREACH_REVERSE|FOREACH_REVERSE_SAFE)|(?:foreach|foreach_ptr|foreach_node|foreach_oid|foreach_int|foreach_xid|foreach_delete_current|forboth|for_both_cell|forthree|for_fourth_cell|for_each_from|dlist_foreach(?:_modify)?|dclist_foreach(?:_modify)?|slist_foreach(?:_modify)?|hash_seq_search|SGITITERATE))\s*\("#
);
pattern!(
    GENERATE_MACRO,
    r#"^(?:TAILQ|STAILQ|LIST|SLIST|RB|SPLAY)_(?:HEAD|ENTRY|PROTOTYPE|PROTOTYPE_STATIC|GENERATE|GENERATE_STATIC)\s*\("#
);
pattern!(ENUM_MACRO, r#"^[A-Z][A-Z0-9_]*_KEYS\s*\("#);
pattern!(
    FILE_SCOPE_STATEMENT_MACRO,
    r#"^(?:PG_MODULE_MAGIC(?:_EXT)?|PG_FUNCTION_INFO_V1|PGDLLEXPORT|PG_KEYWORD|PG_FUNCTION_ARGS|PG_USED_FOR_ASSERTS_ONLY|DECLARE_[A-Z][A-Z0-9_]*|MAKE_SYSCACHE)\s*\("#
);
pattern!(CATALOG_STRUCT, r#"^CATALOG\s*\("#);
pattern!(BKIMACRO, r#"\bBKI_[A-Z0-9_]*(?:\s*\([^)\n]*\))?"#);
pattern!(STRING_MACRO, r#"\b[A-Z][A-Z0-9_]*_FEATURE\s*\([^)\n]*\)"#);
pattern!(
    ANNOTATION_MACRO,
    r#"\b(?:printflike|__dead|__packed|__unused|__maybe_unused|__attribute__|pg_attribute_\w+)\s*\([^)\n]*(?:\)[^)\n]*)?\)"#
);
pattern!(
    BARE_ANNOTATION,
    r#"\b(?:__dead|__packed|__unused|__maybe_unused|\w*DLL(?:IMPORT|EXPORT)|\w+_EXTERN|\w+_NORETURN|\w+_STDCALL|\w+_INLINE|PG_USED_FOR_ASSERTS_ONLY|NON_EXEC_STATIC|pg_attribute_\w+|WINAPI|APIENTRY|WINBASEAPI|CALLBACK|_CRTIMP|UNITTEST|WARN_UNUSED_RESULT|z_const)\b"#
);
pattern!(
    PRINTF_ATTRIBUTE_MACRO,
    r#"\b[A-Z][A-Z0-9_]*_PRINTF\s*\(\s*\d+\s*,\s*\d+\s*\)"#
);
pattern!(
    BLOCK_BEGIN_END_MACRO,
    r#"^[A-Z][A-Z0-9_]*_(?:BEGIN|END)(?:_[A-Z0-9_]+)?\s*(?:\(.*\))?$"#
);
pattern!(
    DECLARATION_STATEMENT_MACRO,
    r#"^[A-Z][A-Z0-9_]*\(\s*(?:const\s+|struct\s+|unsigned\s+|signed\s+)*[A-Za-z_]\w*\s+\**\s*[A-Za-z_]\w*\s*[=;,\[\)]"#
);
pattern!(
    EMPTY_ARG_MACRO_LINE,
    r#"^[A-Z][A-Z0-9_]*\([^()\n]*,\s*[,)][^()\n]*\)?\s*[,;]?$"#
);
pattern!(BUILTIN_AVAILABLE, r#"\b__builtin_available\s*\([^()\n]*\)"#);
pattern!(VA_ARG_CALL, r#"\bva_arg\s*\("#);
pattern!(
    LONE_ANNOTATION_MACRO_LINE,
    r#"^[A-Z][A-Z0-9_]{2,}(?:\s*\([^()\n]*\))?(?:\s+[A-Z][A-Z0-9_]{2,}(?:\s*\([^()\n]*\))?)*$"#
);
pattern!(DECLARATION_START_LINE, r#"^[A-Za-z_][^={}]*\("#);
pattern!(BARE_MACRO_OPEN_LINE, r#"^[A-Z][A-Z0-9_]*\($"#);
pattern!(
    TYPE_ARG_MACRO_CALL,
    r#"[=(,]\s*[A-Za-z_]\w*\s*\((?:[^()\n;]*,)?(\s*(?:const\s+)?(?:unsigned\s+|signed\s+)?(?:void|char|short|int|long|float|double|struct\s+\w+|\w+_t)\s*\*+\s*)\)"#
);
pattern!(
    PARAM_PREFIX_MACRO,
    r#"\(\s*([A-Z][A-Z0-9_]*_)\s+(?:struct|const|unsigned|signed|void|char|short|int|long|float|double)\b"#
);
pattern!(
    ANNOTATION_BEFORE_TYPE,
    r#"\b([A-Z][A-Z0-9_]{2,})[ \t]+[A-Za-z_]\w*[ \t]+\**[A-Za-z_]\w*\s*\("#
);
pattern!(
    TYPE_ANNOTATION_NAME,
    r#"\b([A-Za-z_]\w*)[ \t]+([A-Z][A-Z0-9_]{2,})[ \t]+([A-Za-z_]*[a-z]\w*)\s*(\[[^\]\n]*\])?\s*[=;,]"#
);
pattern!(
    NAME_ANNOTATION_INIT,
    r#"\b([A-Za-z_]\w*)[ \t]+([A-Za-z_]*[a-z]\w*)[ \t]+([A-Z][A-Z0-9_]{2,})\s*="#
);
pattern!(
    POINTER_QUALIFIER_MACRO,
    r#"\*[ \t]*([a-z_]\w*)[ \t]+([A-Za-z_]\w*)\s*[;=,\[)]"#
);
pattern!(SHORT_HEX_ESCAPE, r#"\\x[0-9a-fA-F][^0-9a-fA-F]"#);
pattern!(
    TYPE_MACRO,
    r#"\b(?:TAILQ|STAILQ|LIST|SLIST|RB|SPLAY)_(?:HEAD|ENTRY)\s*\([^)\n]*\)"#
);
pattern!(
    HEAD_INITIALIZER,
    r#"\b(?:(?:TAILQ|STAILQ|LIST|SLIST)_(?:HEAD_)?INITIALIZER|RB_INITIALIZER|SPLAY_INITIALIZER)\s*\([^)\n]*\)"#
);

fn fill(target: &mut [u8], text: &[u8]) {
    target.fill(b' ');
    let count = target.len().min(text.len());
    target[..count].copy_from_slice(&text[..count]);
}

fn replace(line: &mut [u8], pat: &Regex, value: &[u8]) {
    for r in pat.find_iter(line).map(|m| m.range()).collect::<Vec<_>>() {
        fill(&mut line[r], value);
    }
}
fn rewrite(line: &mut [u8], value: &[u8]) {
    let start = line.len() - line.trim_ascii_start().len();
    fill(&mut line[start..], value);
}

/// Blank each `__attribute__((...))` with balanced parentheses. Attribute
/// arguments can nest, as in __attribute__((visibility("default"))), which
/// the one-level ANNOTATION_MACRO pattern cannot span.
fn blank_attributes(line: &mut [u8]) {
    let mut from = 0;
    while let Some(at) = line[from..]
        .windows(13)
        .position(|w| w == b"__attribute__")
        .map(|i| i + from)
    {
        let mut i = at + 13;
        while line.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if line.get(i) != Some(&b'(') {
            from = at + 13;
            continue;
        }
        let mut depth = 0;
        let mut end = None;
        for (j, &b) in line.iter().enumerate().skip(i) {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(j + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else {
            return;
        };
        line[at..end].fill(b' ');
        from = end;
    }
}

fn c_inline(line: &mut [u8]) {
    blank_attributes(line);
    for (pat, value) in [
        (&*STRING_MACRO, &b"\"\""[..]),
        (&ANNOTATION_MACRO, b""),
        (&PRINTF_ATTRIBUTE_MACRO, b""),
        (&TYPE_MACRO, b"struct c_macro"),
        (&HEAD_INITIALIZER, b"0"),
        (&BARE_ANNOTATION, b""),
    ] {
        replace(line, pat, value)
    }
    for start in VA_ARG_CALL
        .find_iter(line)
        .map(|m| m.end())
        .collect::<Vec<_>>()
    {
        let mut depth = 1;
        let mut comma = None;
        for i in start..line.len() {
            match line[i] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                b',' if depth == 1 && comma.is_none() => comma = Some(i + 1),
                _ => {}
            }
            if depth == 0 {
                if let Some(c) = comma {
                    rewrite(&mut line[c..i], b"0");
                }
                break;
            }
        }
    }
    const KEYWORDS: &[&[u8]] = &[
        b"struct",
        b"union",
        b"enum",
        b"const",
        b"static",
        b"unsigned",
        b"signed",
        b"long",
        b"short",
        b"volatile",
        b"register",
        b"case",
        b"return",
        b"goto",
        b"typedef",
        b"else",
        b"extern",
    ];
    const QUALIFIERS: &[&[u8]] = &[
        b"const",
        b"volatile",
        b"restrict",
        b"__restrict",
        b"__restrict__",
        b"register",
    ];
    for (pat, index, skip, value) in [
        (&*TYPE_ARG_MACRO_CALL, 1, &[] as &[&[u8]], &b"0"[..]),
        (&TYPE_ANNOTATION_NAME, 2, KEYWORDS, b""),
        (&NAME_ANNOTATION_INIT, 3, KEYWORDS, b""),
        (&POINTER_QUALIFIER_MACRO, 1, QUALIFIERS, b""),
        (&PARAM_PREFIX_MACRO, 1, &[], b""),
        (&ANNOTATION_BEFORE_TYPE, 1, &[], b""),
    ] {
        let ranges = pat
            .captures_iter(line)
            .filter(|m| !skip.contains(&&m[1]))
            .filter_map(|m| m.get(index).map(|item| item.range()))
            .collect::<Vec<_>>();
        for r in ranges {
            fill(&mut line[r], value);
        }
    }
    for _ in 0..2 {
        for i in SHORT_HEX_ESCAPE
            .find_iter(line)
            .map(|m| m.start())
            .collect::<Vec<_>>()
        {
            line[i] = b' ';
        }
    }
    replace(line, &BUILTIN_AVAILABLE, b"1");
    replace(line, &BKIMACRO, b"");
    for i in 0..line.len().saturating_sub(3) {
        if matches!(&line[i..i + 4], b", >)" | b", <)") {
            line[i + 2] = b'0';
        }
    }
}
fn balanced_end(lines: &[&mut [u8]], i: usize) -> usize {
    macro_span(lines, i).0
}

// A statement macro must balance exactly. A negative depth closes an
// enclosing function call, so its argument is not a standalone statement.
fn macro_span(lines: &[&mut [u8]], i: usize) -> (usize, bool) {
    let mut depth = 0;
    for (j, text) in lines.iter().enumerate().skip(i) {
        for b in text.iter() {
            match b {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
        }
        if depth <= 0 {
            return (j, depth == 0);
        }
    }
    (lines.len() - 1, false)
}
fn c_line(lines: &mut [&mut [u8]], i: usize) -> usize {
    let t = lines[i].trim_ascii();
    if matches!(t, b"BEGIN_CATALOG_STRUCT" | b"END_CATALOG_STRUCT")
        || ENUM_MACRO.is_match(t)
        || BLOCK_BEGIN_END_MACRO.is_match(t)
        || EMPTY_ARG_MACRO_LINE.is_match(t)
        || !CONTROL_ITERATOR_MACRO.is_match(t)
            && LONE_ANNOTATION_MACRO_LINE.is_match(t)
            && lines[i + 1..]
                .iter()
                .map(|l| l.trim_ascii())
                .find(|s| !s.is_empty())
                .is_some_and(|s| DECLARATION_START_LINE.is_match(s))
    {
        lines[i].fill(b' ');
    } else if CATALOG_STRUCT.is_match(t) {
        rewrite(lines[i], b"struct c_catalog");
    } else if CONTROL_ITERATOR_MACRO.is_match(t) {
        let end = lines[i..]
            .iter()
            .position(|l| l.contains(&b')'))
            .map_or(lines.len() - 1, |j| i + j);
        let braces = lines[i..=end].iter().any(|l| l.contains(&b'{'));
        rewrite(lines[i], if braces { b"for (;;) {" } else { b"for (;;)" });
        for line in &mut lines[i + 1..=end] {
            line.fill(b' ');
        }
        return end;
    } else if FILE_SCOPE_STATEMENT_MACRO.is_match(t)
        || DECLARATION_STATEMENT_MACRO.is_match(t)
        || GENERATE_MACRO.is_match(t)
    {
        let (end, standalone) = if FILE_SCOPE_STATEMENT_MACRO.is_match(t) {
            (balanced_end(lines, i), true)
        } else if GENERATE_MACRO.is_match(t) {
            (
                lines[i..]
                    .iter()
                    .position(|l| l.contains(&b';'))
                    .map_or(lines.len() - 1, |j| i + j),
                true,
            )
        } else {
            let (end, balanced) = macro_span(lines, i);
            (end, balanced && lines[end].trim_ascii().ends_with(b";"))
        };
        if standalone {
            for line in &mut lines[i..=end] {
                line.fill(b' ');
            }
            return end;
        }
        c_inline(lines[i]);
    } else if t.starts_with(b"__attribute__") && !t.windows(8).any(|s| s == b" extern ") {
        // A declaration after the attribute on the same line stays.
        let mut rest = lines[i].to_vec();
        blank_attributes(&mut rest);
        let tail = rest.trim_ascii();
        if tail.is_empty() || tail == b";" {
            let semi = t.ends_with(b";");
            rewrite(lines[i], if semi { b";" } else { b"" });
        } else {
            lines[i].copy_from_slice(&rest);
            c_inline(lines[i]);
        }
    } else if BARE_MACRO_OPEN_LINE.is_match(t) {
        let (end, balanced) = macro_span(lines, i);
        if balanced
            && matches!(lines[end].trim_ascii(), b")" | b");")
            && lines[i + 1..end].iter().any(|l| l.contains(&b';'))
        {
            lines[i].fill(b' ');
            lines[end].fill(b' ');
        }
    } else {
        c_inline(lines[i]);
    }
    i
}

pattern!(JL_ANNOTATION, r"\bJL_[A-Z][A-Z0-9_]*\b(?:\s*\([^)\n]*\))?");
fn template_decltypes(src: &mut [u8]) {
    let mut at = 0;
    while let Some(offset) = find(&src[at..], b"decltype(") {
        let start = at + offset;
        at = start + 9;
        let begin = src[..start]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |x| x + 1);
        let prefix = &src[begin..start];
        if !prefix.contains(&b'<')
            || ![&b"void_t<"[..], b",", b"std::is_", b"struct ", b"using "]
                .iter()
                .any(|w| find(prefix, w).is_some())
        {
            continue;
        }
        if let Some(end) = call_end(src, at - 1) {
            for b in &mut src[start..end] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            src[start..start + 4].copy_from_slice(b"void");
            at = end;
        }
    }
}

pub(super) fn mask(src: &[u8], cpp: bool) -> Vec<u8> {
    let mut result = src.to_vec();
    let libcxx = cpp && src.windows(8).any(|s| s == b"_LIBCPP_");
    if libcxx {
        libcxx_checks(&mut result);
    }
    if cpp {
        template_decltypes(&mut result);
        replace(&mut result, &JL_ANNOTATION, b"");
    }
    let mut lines = result.split_mut(|&b| b == b'\n').collect::<Vec<_>>();
    let mut branches = Vec::new();
    let mut saw_brace = false;
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim_ascii();
        if let Some(directive) = t.strip_prefix(b"#") {
            // Before the first brace, let the grammar read includes directly.
            // Later includes might be inside an enum or initializer, where
            // a directive would damage the tree. A comment preserves both
            // offsets and the actual enclosing node for cpp_sites.
            if cpp
                && !branches.contains(&true)
                && directive
                    .trim_ascii_start()
                    .strip_prefix(b"include")
                    .is_some_and(|arg| matches!(arg.trim_ascii_start().first(), Some(b'"' | b'<')))
            {
                if saw_brace {
                    let start = lines[i].len() - lines[i].trim_ascii_start().len();
                    lines[i][start..start + 2].copy_from_slice(b"//");
                }
                i += 1;
                continue;
            }
            let mut fields = directive
                .split(|b| b.is_ascii_whitespace())
                .filter(|s| !s.is_empty());
            match fields.next() {
                Some(k @ (b"if" | b"ifdef" | b"ifndef")) => branches.push(
                    k == b"if" && fields.next() == Some(&b"0"[..])
                        || cpp && t.windows(16).any(|x| x == b"__cpp_lib_ranges"),
                ),
                Some(b"else" | b"elif") => {
                    if let Some(v) = branches.last_mut() {
                        *v = !cpp || !*v;
                    }
                }
                Some(b"endif") => {
                    branches.pop();
                }
                _ => {}
            }
            // Finish backslash continuations first. If the last directive
            // line opened a block comment, blank through its close. A
            // backslash on that closing line cannot resume the directive.
            while lines[i].trim_ascii_end().ends_with(b"\\") && i + 1 < lines.len() {
                lines[i].fill(b' ');
                i += 1;
            }
            let comment = !cpp
                && lines[i]
                    .windows(2)
                    .rposition(|s| s == b"/*")
                    .is_some_and(|open| !lines[i][open + 2..].windows(2).any(|s| s == b"*/"));
            lines[i].fill(b' ');
            if comment {
                while i + 1 < lines.len() {
                    i += 1;
                    let closed = lines[i].windows(2).any(|s| s == b"*/");
                    lines[i].fill(b' ');
                    if closed {
                        break;
                    }
                }
            }
        } else if branches.contains(&true) {
            lines[i].fill(b' ');
        } else if !cpp {
            i = c_line(&mut lines, i);
        } else {
            if libcxx {
                libcxx_line(lines[i]);
            }
            let start = i;
            i = cpp_line(&mut lines, i);
            if !saw_brace {
                saw_brace = lines[start..=i].iter().any(|line| line.contains(&b'{'));
            }
        }
        i += 1;
    }
    result
}
pattern!(
    CPP_TYPEDEF_MACRO_TYPE,
    r#"^\s*typedef\s+([A-Za-z_]\w*)\s*(\([^()\n;]*\))\s*[A-Za-z_]\w*\s*;\s*$"#
);
pattern!(
    CPP_ANNOTATION_MACRO,
    r#"\b(?:FMT_(?:API|FUNC|EXPORT|INLINE(?:_VARIABLE)?|CONSTEXPR(?:20|_STRING)?|CONSTEVAL|ALWAYS_INLINE|NODISCARD|NORETURN|DEPRECATED|MAYBE_UNUSED|NO_UNIQUE_ADDRESS|LIFETIMEBOUND|BUILTIN)|JSON_(?:HEDLEY_[A-Z0-9_]+|EXPLICIT|INLINE_VARIABLE)|DOCTEST_(?:INTERFACE(?:_DECL|_DEF)?|CONSTEXPR(?:_FUNC)?|NOEXCEPT|INLINE|NOINLINE|NORETURN|THREAD_LOCAL|ATTRIBUTE_[A-Z0-9_]+)|GTEST_API_|GMOCK_API_|GTEST_NO_INLINE_|GTEST_MUST_USE_RESULT_|GTEST_INTERNAL_EMPTY_BASE_CLASS|GTEST_ATTRIBUTE_NO_SANITIZE_[A-Z_]+|ATTRIBUTE_TARGET_[A-Z0-9_]+|ATTRIBUTE_NO_SANITIZE_[A-Z0-9_]+|NO_SANITIZE_[A-Z0-9_]+|__stdcall|CALLBACK|WINAPI)\b"#
);
pattern!(
    CPP_ANNOTATION_FUNCTION_LIKE_MACRO,
    r#"\b(?:_LIBCPP_NO_SANITIZE|GTEST_API_|GMOCK_API_|GTEST_DISABLE_MSC_WARNINGS_PUSH_|GTEST_DISABLE_MSC_WARNINGS_POP_|GTEST_ATTRIBUTE_[A-Za-z0-9_]+|GTEST_INTERNAL_DEPRECATED|GTEST_LOCK_EXCLUDED_|GTEST_EXCLUSIVE_LOCK_REQUIRED_|DOCTEST_MSVC_SUPPRESS_WARNING|DOCTEST_CLANG_SUPPRESS_WARNING|DOCTEST_GCC_SUPPRESS_WARNING|__attribute__)\s*\("#
);
pattern!(
    CPP_TEST_MACRO,
    r#"^(\s*)(?:TEST|TEST_F|TEST_P|TYPED_TEST|TYPED_TEST_P|MATCHER|TEST_CASE(?:_[A-Z0-9_]+)*|TEMPLATE_TEST_CASE(?:_[A-Z0-9_]+)*|SCENARIO|GIVEN|WHEN|THEN)\s*\("#
);
pattern!(
    CPP_DOCTEST_CONTROL_MACRO,
    r#"^(\s*)(?:SECTION|SUBCASE|AND_WHEN|AND_THEN)\s*\(.*\)\s*"#
);
pattern!(
    CPP_STATEMENT_MACRO_LINE,
    r#"^(?:CAPTURE|INFO|WARN|FAIL|SUCCEED|ADD_FAILURE(?:_AT)?|EXPECT(?:_[A-Z0-9_]+)?|ASSERT(?:_[A-Z0-9_]+)?|CHECK(?:_[A-Z0-9_]+)?|REQUIRE(?:_[A-Z0-9_]+)?|STATIC_REQUIRE(?:_[A-Z0-9_]+)?|JSON_(?:ASSERT|THROW|DIAGNOSTIC_IGNORE)|GTEST_(?:DEFINE|DISABLE|ALLOW|SUPPRESS)[A-Za-z0-9_]*|GMOCK_[A-Za-z0-9_]+)\s*\("#
);
pattern!(
    CPP_STATEMENT_REPLACEMENT_MACRO_LINE,
    r#"^(?:CAPTURE|INFO|WARN|FAIL|SUCCEED|ADD_FAILURE(?:_AT)?|EXPECT(?:_[A-Z0-9_]+)?|ASSERT(?:_[A-Z0-9_]+)?|CHECK(?:_[A-Z0-9_]+)?|REQUIRE(?:_[A-Z0-9_]+)?|STATIC_REQUIRE(?:_[A-Z0-9_]+)?|JSON_(?:ASSERT|THROW|DIAGNOSTIC_IGNORE))\s*\("#
);
pattern!(
    CPP_HEDLEY_FUNCTION_LIKE_MACRO,
    r#"\bJSON_HEDLEY_[A-Z0-9_]+\s*\("#
);
pattern!(
    CPP_DEPENDENT_TEMPLATE,
    r#"(\.|->)template\s+([A-Za-z_][A-Za-z0-9_]*)"#
);
pattern!(
    CPP_MEMBER_OPERATOR,
    r#"(\.|->)operator\s*(?:\[\]|\(\)|[+\-*/<>=!&|^%,]+)"#
);
pattern!(
    CPP_OPERATOR_CALL,
    r#"(?:::)?operator\s*(?:<<|>>|\[\]|\(\)|[+\-*/<>=!&|^%,]+)\s*\("#
);
pattern!(
    CPP_DEPENDENT_TYPENAME_TEMPORARY,
    r#"=\s*typename\s+[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+\s*\{\}"#
);
pattern!(
    CPP_DEPENDENT_TYPENAME_PAREN,
    r#"=\s*typename\s+[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+\s*\("#
);
pattern!(
    CPP_DEPENDENT_TYPENAME_CONSTRUCTOR,
    r#"\btypename\s+[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+\s*\("#
);
pattern!(
    CPP_ARRAY_REFERENCE_TEMPLATE_DEFAULT,
    r#"typename\s+[A-Za-z_][A-Za-z0-9_]*\s*=\s*[A-Za-z_][A-Za-z0-9_]*\s*\(\s*&\s*\)\s*\[[^\]\n]+\]"#
);
pattern!(
    CPP_POINTER_TEMPLATE_DEFAULT,
    r#"typename\s+[A-Za-z_][A-Za-z0-9_]*\s*=\s*(?:const\s+)?[A-Za-z_][A-Za-z0-9_:]*\s*\*"#
);
pattern!(
    CPP_COMMENTED_POINTER_PARAM,
    r#"[A-Za-z_][A-Za-z0-9_:]*\s*\*\s*/\*[^*\n]*\*/"#
);
pattern!(
    CPP_MEMBER_POINTER_DECL,
    r#"[A-Za-z_][A-Za-z0-9_:]*\s*\(\s*[A-Za-z_][A-Za-z0-9_:]*::\*[A-Za-z_][A-Za-z0-9_]*\s*\)\s*\("#
);
pattern!(
    CPP_MEMBER_POINTER_FIELD,
    r#"(?:const\s+)?[A-Za-z_][A-Za-z0-9_:<>]*\s+[A-Za-z_][A-Za-z0-9_:<>]*::\*[A-Za-z_][A-Za-z0-9_]*"#
);
pattern!(
    CPP_MEMBER_FUNCTION_POINTER_TEMPLATE_ARG,
    r#"[A-Za-z_][A-Za-z0-9_:<>]*\s+\([A-Za-z_][A-Za-z0-9_:<>]*::\*\)\(\)\s*const"#
);
pattern!(CPP_EMPTY_BRACE_DEFAULT, r#"=\s*\{\}"#);
pattern!(CPP_TEMPLATE_POINTER_DEFAULT, r#">\s*\*\s*=\s*nullptr\s*>"#);
pattern!(
    CPP_ENABLE_IF_POINTER_DEFAULT,
    r#"typename[ \t]+(?:[A-Za-z_][A-Za-z0-9_]*::)*[A-Za-z_]*enable_if[^;\n]*::type[ \t]*\*[ \t]*="#
);
pattern!(
    CPP_ENABLE_IF_TYPE_POINTER_TEMPLATE_DEFAULT_LINE,
    r#"::type[ \t]*\*[ \t]*=[ \t]*nullptr>"#
);
pattern!(
    CPP_ENABLE_IF_TYPE_POINTER_PARAM_LINE,
    r#"::type[ \t]*\*[ \t]*$"#
);
pattern!(CPP_UNSIGNED_CAST, r#"\bunsigned\(([^)\n]+)\)"#);
pattern!(
    CPP_ANONYMOUS_ENUM,
    r#"\benum\s*:\s*[A-Za-z_][A-Za-z0-9_:]*\b"#
);
pattern!(CPP_EXPLICIT_OPERATOR_CALL, r#"operator\(\)<[^>\n]+>\("#);
pattern!(
    CPP_CONVERSION_OPERATOR_DECL,
    r#"operator\s+[A-Za-z_][A-Za-z0-9_:<>]*\s*\(\s*\)"#
);
pattern!(
    CPP_STD_INTEGRAL_CONSTANT_BOOL_EXPRESSION_LINE,
    r#"^template<[^>]+>\s*struct\s+[A-Za-z_][A-Za-z0-9_]*\s*:\s*std::integral_constant\s*<\s*bool\s*,[^>]+>\s*\{\s*\};?$"#
);
pattern!(
    CPP_BOOL_CONSTANT_CALL,
    r#"bool_constant<[A-Za-z_][A-Za-z0-9_:<>]*\(\)>"#
);
pattern!(
    CPP_BOOL_CONSTANT_CALL_LINE,
    r#"^template<[^>]+>\s*struct\s+[A-Za-z_][A-Za-z0-9_]*\s*:\s*bool_constant<[A-Za-z_][A-Za-z0-9_:<>]*\(\)>\s*\{\s*\};?$"#
);
pattern!(
    CPP_GTEST_POINTER_TEMPLATE_DEFAULT,
    r#"typename\s+R\s*,\s*R\s*\*\s*=\s*nullptr"#
);
pattern!(
    CPP_MEMBER_POINTER_DECLTYPE,
    r#"decltype\s*\(\s*\([^;\n]*->\*[^;\n]*\)\s*\(\s*\)\s*\)"#
);
pattern!(
    CPP_DIRECT_INITIALIZER_TERNARY,
    r#"^\s*(?:const\s+)?[A-Za-z_][A-Za-z0-9_:<>]*\s*&\s+[A-Za-z_][A-Za-z0-9_]*\s*\([^;\n]*\?\s*[^;\n]*:\s*$"#
);
pattern!(
    CPP_NO_ARG_GTEST_MACRO_LINE,
    r#"^GTEST_[A-Z0-9_]+_\(\)\s*;?\s*(?://.*)?$"#
);
fn cpp_replacements(line: &mut [u8]) {
    replace(line, &CPP_DEPENDENT_TYPENAME_TEMPORARY, b"= T{}");
    replace(line, &CPP_DEPENDENT_TYPENAME_PAREN, b"= T(");
    replace(line, &CPP_DEPENDENT_TYPENAME_CONSTRUCTOR, b"T(");
    replace(
        line,
        &CPP_ARRAY_REFERENCE_TEMPLATE_DEFAULT,
        b"typename Array = T",
    );
    replace(line, &CPP_POINTER_TEMPLATE_DEFAULT, b"typename Ptr = T");
    replace(line, &CPP_COMMENTED_POINTER_PARAM, b"T* unused");
    replace(line, &CPP_MEMBER_POINTER_DECL, b"size_t (*Fn)(");
    replace(line, &CPP_MEMBER_POINTER_FIELD, b"int *field_");
    replace(
        line,
        &CPP_MEMBER_FUNCTION_POINTER_TEMPLATE_ARG,
        b"PropertyType (*)()",
    );
    replace(line, &CPP_EMPTY_BRACE_DEFAULT, b"= 0");
    replace(line, &CPP_TEMPLATE_POINTER_DEFAULT, b"> = 0 >");
    replace(line, &CPP_ENABLE_IF_POINTER_DEFAULT, b"typename = void");
    replace(
        line,
        &CPP_GTEST_POINTER_TEMPLATE_DEFAULT,
        b"typename R, int N = 0",
    );
    replace(line, &CPP_MEMBER_POINTER_DECLTYPE, b"int");
    replace(line, &CPP_ANONYMOUS_ENUM, b"enum cxx_enum");
    replace(line, &CPP_EXPLICIT_OPERATOR_CALL, b"call(");
}
pattern!(
    BEGIN_NAMESPACE,
    r"^[A-Z][A-Z0-9_]*_(?:BEGIN(?:_SUB)?_NAMESPACE|NAMESPACE_BEGIN)\b"
);
pattern!(
    END_NAMESPACE,
    r"^[A-Z][A-Z0-9_]*_(?:END(?:_SUB)?_NAMESPACE|NAMESPACE_END)\b"
);
pattern!(
    BLANK_MACRO,
    r"^(?:(?:MOCK_METHOD|GMOCK_DECLARE_KIND_|GTEST_COMPILE_ASSERT_|GTEST_DISALLOW_COPY_AND_ASSIGN_|GTEST_REPEATER_METHOD_|GTEST_REVERSE_REPEATER_METHOD_|GTEST_IMPL_FORMAT_C_STRING_AS_POINTER_|GTEST_IMPL_FORMAT_C_STRING_AS_STRING_|GTEST_IMPL_CMP_HELPER_|VISIT_TYPE|SPECIALIZE_MAKE_SIGNED|FMT_TYPE_CONSTANT|FMT_FORMAT_AS|JSON_IMPLEMENT_OPERATOR|BENCHMARK_CAPTURE|SETUP_TESTCASES)\(|NLOHMANN_DEFINE_|NLOHMANN_JSON_SERIALIZE_ENUM|DOCTEST_|TEST_CASE_TEMPLATE_INVOKE)"
);
pattern!(
    SPECIAL_CALL,
    r"\b(FMT_ENABLE_IF|FMT_SO_VISIBILITY|FMT_VISIBILITY|DOCTEST_REF_WRAP|GTEST_BIND_|GTEST_REMOVE_REFERENCE_AND_CONST_|GMOCK_KIND_OF_|GMOCK_FLAG|DOCTEST_STRINGIFY|__declspec|JSON_HEDLEY_LIKELY|JSON_HEDLEY_UNLIKELY|STRINGIZE|DOCTEST_BRANCH_ON_DISABLED)\("
);
fn find(s: &[u8], word: &[u8]) -> Option<usize> {
    s.windows(word.len()).position(|w| w == word)
}
fn swap(line: &mut [u8], from: &[u8], to: &[u8]) {
    let mut at = 0;
    while let Some(i) = find(&line[at..], from) {
        at += i;
        fill(&mut line[at..at + from.len()], to);
        at += from.len();
    }
}
fn call_end(line: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, &byte) in line.iter().enumerate().skip(open) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}
// fmt expands these prefixes to compiler pragmas or nothing. In particular,
// "suppress : 4251" can otherwise become the name of the following method.
// Keep the rest of the line and all source offsets, including after a pragma
// string containing escaped quotes or parentheses.
pattern!(
    FMT_DIAGNOSTIC_PREFIX,
    r#"^[ \t]*FMT_(?:MSC_WARNING\([ \t]*suppress[ \t]*:[ \t]*[0-9]+[ \t]*\)|GCC_PRAGMA\([ \t]*"(?:[^"\\]|\\.)*"[ \t]*\))"#
);

fn cpp_calls(line: &mut [u8]) {
    if line.trim_ascii_start().starts_with(b"FMT_") {
        if let Some(span) = FMT_DIAGNOSTIC_PREFIX.find(line).map(|m| m.range()) {
            line[span].fill(b' ');
        }
    }
    for re in [
        &*SPECIAL_CALL,
        &CPP_HEDLEY_FUNCTION_LIKE_MACRO,
        &CPP_ANNOTATION_FUNCTION_LIKE_MACRO,
    ] {
        let mut start = 0;
        while let Some(m) = re.find_at(line, start) {
            let Some(end) = call_end(line, m.end() - 1) else {
                break;
            };
            let inner = &line[m.end()..end - 1];
            let replacement: &[u8] = match &line[m.start()..m.end() - 1] {
                b"FMT_ENABLE_IF" => b"typename T = void",
                b"DOCTEST_REF_WRAP" | b"GTEST_REMOVE_REFERENCE_AND_CONST_" => b"T",
                b"GTEST_BIND_" => b"TestSel",
                b"GMOCK_KIND_OF_" => b"kBool",
                b"GMOCK_FLAG" => b"gmock_flag",
                b"DOCTEST_STRINGIFY" => b"\"expr\"",
                b"STRINGIZE" => b"\"s\"",
                b"DOCTEST_BRANCH_ON_DISABLED" => b"{}",
                b"JSON_HEDLEY_LIKELY" | b"JSON_HEDLEY_UNLIKELY" => inner,
                _ => b"",
            };
            let replacement = replacement.to_vec();
            let pos = m.start();
            fill(&mut line[pos..end], &replacement);
            start = end;
        }
    }
    for m in CPP_MEMBER_OPERATOR.find_iter(&line.to_vec()) {
        fill(
            &mut line[m.range()],
            if m.as_bytes().starts_with(b"->") {
                b"->op"
            } else {
                b".op"
            },
        );
    }
    for (pat, prefix) in [
        (&*CPP_OPERATOR_CALL, &b"op"[..]),
        (&CPP_CONVERSION_OPERATOR_DECL, b"convert"),
    ] {
        let matches = pat
            .find_iter(line)
            .filter_map(|m| {
                let s = m.as_bytes();
                let pos = s.iter().rposition(|&b| b == b'(')?;
                let scope = if s.starts_with(b"::") { 2 } else { 0 };
                Some(m.start() + scope..m.start() + s[..pos].trim_ascii_end().len())
            })
            .collect::<Vec<_>>();
        for r in matches {
            let name = &mut line[r];
            name.fill(b'_');
            let len = prefix.len().min(name.len());
            name[..len].copy_from_slice(&prefix[..len]);
        }
    }
    for cap in CPP_DEPENDENT_TEMPLATE.captures_iter(&line.to_vec()) {
        let text = [&cap[1], &cap[2]].concat();
        if let Some(m) = cap.get(0) {
            fill(&mut line[m.range()], &text);
        }
    }
    for m in CPP_UNSIGNED_CAST.find_iter(&line.to_vec()) {
        line[m.start()..m.start() + 8].copy_from_slice(b"uint32_t");
    }
}
fn cpp_line(lines: &mut [&mut [u8]], i: usize) -> usize {
    // `typedef Array(void) Array;` names a function-like macro in type
    // position. Unless the first name is a type operator such as
    // `decltype(nullptr)`, an identifier, a parenthesised list and another
    // identifier is no C++ declarator, so blank the arguments and parse
    // `typedef Array Array;`.
    const TYPE_OPERATORS: &[&[u8]] = &[
        b"decltype",
        b"typeof",
        b"__typeof",
        b"__typeof__",
        b"typeof_unqual",
        b"_Atomic",
        b"alignas",
        b"_Alignas",
        b"__declspec",
        b"__attribute__",
    ];
    if let Some(args) = CPP_TYPEDEF_MACRO_TYPE
        .captures(lines[i])
        .filter(|c| !TYPE_OPERATORS.contains(&&c[1]))
        .and_then(|c| c.get(2))
        .map(|m| m.range())
    {
        lines[i][args].fill(b' ');
        return i;
    }
    let t = lines[i].trim_ascii();
    let starts = |s: &[u8]| t.starts_with(s);
    let contains = |s: &[u8]| find(t, s).is_some();
    if let Some(pos) = find(lines[i], b"FMT_ENABLE_IF(") {
        if call_end(lines[i], pos + 13).is_none() {
            let end = balanced_end(lines, i);
            fill(&mut lines[i][pos..], b"int = 0>");
            for l in &mut lines[i + 1..=end] {
                l.fill(b' ');
            }
            return end;
        }
    }
    if contains(b"std::enable_if<") && !contains(b"::type") {
        let end = lines[i + 1..]
            .iter()
            .position(|l| find(l, b"::type").is_some())
            .map_or(lines.len() - 1, |j| i + j + 1);
        if starts(b"using ") && contains(b"= typename std::enable_if<") {
            if let Some(pos) = find(lines[i], b"= typename") {
                fill(&mut lines[i][pos..], b"= void;");
            }
        } else if starts(b"template") && contains(b"= std::enable_if<") {
            rewrite(lines[i], b"template <typename E = void>");
        } else if let Some(pos) = find(lines[i], b"typename std::enable_if<") {
            fill(&mut lines[i][pos..], b"typename E=void>");
        } else {
            rewrite(lines[i], b"int* enabler");
        }
        for l in &mut lines[i + 1..=end] {
            l.fill(b' ');
        }
        return end;
    }
    if CPP_ENABLE_IF_TYPE_POINTER_TEMPLATE_DEFAULT_LINE.is_match(t) && contains(b"enable_if") {
        if let Some(pos) = lines[i]
            .windows(b"typename ".len())
            .rposition(|w| w == b"typename ")
        {
            fill(&mut lines[i][pos..], b"typename E=void>");
            return i;
        }
    }
    if CPP_ENABLE_IF_POINTER_DEFAULT.is_match(t)
        && !CPP_ENABLE_IF_TYPE_POINTER_TEMPLATE_DEFAULT_LINE.is_match(t)
    {
        rewrite(lines[i], b"int* p = nullptr");
        if let Some(next) = lines.get_mut(i + 1) {
            if find(next, b"static_cast").is_some() {
                rewrite(next, b") {");
                return i + 1;
            }
            swap(next, b"nullptr", b"");
        }
        return i;
    }
    if CPP_DIRECT_INITIALIZER_TERNARY.is_match(t) && i + 1 < lines.len() {
        rewrite(lines[i], b"auto cxx_value = value;");
        lines[i + 1].fill(b' ');
        return i + 1;
    }
    if t.ends_with(b"{};")
        && contains(b")")
        && !starts(b"class ")
        && !starts(b"struct ")
        && !starts(b"(void)")
        && !starts(b": std::conditional<")
    {
        let semi = lines[i].trim_ascii_end().len() - 1;
        lines[i][semi] = b' ';
        return i;
    }
    if t == b"};" {
        let mut depth = 1;
        for l in lines[..i].iter().rev() {
            depth += l.iter().filter(|&&b| b == b'}').count() as isize
                - l.iter().filter(|&&b| b == b'{').count() as isize;
            if depth <= 0 {
                let before = l.split(|&b| b == b'{').next().unwrap_or_default();
                if depth == 0
                    && before.contains(&b')')
                    && !before.contains(&b'=')
                    && !before.trim_ascii_start().starts_with(b"return [")
                {
                    rewrite(lines[i], b"}");
                }
                break;
            }
        }
        return i;
    }
    let single: Option<&[u8]> = match t {
        b"FMT_BEGIN_NAMESPACE" => Some(b"namespace fmt {"),
        b"NLOHMANN_JSON_NAMESPACE_BEGIN" => Some(b"namespace nlohmann {"),
        b"NLOHMANN_BASIC_JSON_TPL_DECLARATION" => Some(b"template<typename BasicJsonType>"),
        b"FMT_BEGIN_EXPORT" | b"FMT_END_EXPORT" => Some(b""),
        b"FMT_TRY {" => Some(b"try {"),
        b"FMT_CATCH(...) {}" => Some(b"catch(...) {}"),
        b"JSON_TRY" => Some(b"try"),
        _ if BEGIN_NAMESPACE.is_match(t) => Some(b"namespace ns {"),
        _ if END_NAMESPACE.is_match(t) => Some(b"}"),
        _ if starts(b"JSON_CATCH(...) {}") => Some(b"catch(...) {}"),
        _ if starts(b"JSON_CATCH") || starts(b"JSON_INTERNAL_CATCH") => Some(b"catch(...)"),
        _ if starts(b"export module ")
            || starts(b"import ") && contains(b".")
            || starts(b"JSON_PRIVATE_UNLESS_TESTED")
            || starts(b"FMT_PRAGMA_")
            || contains(b"= delete;") =>
        {
            Some(b"")
        }
        _ if starts(b"return {") => Some(b"return {};"),
        _ if starts(b"std::partial_ordering operator<=>") => {
            Some(b"bool compare_spaceship() const noexcept")
        }
        _ if CPP_STD_INTEGRAL_CONSTANT_BOOL_EXPRESSION_LINE.is_match(t) => {
            Some(b"struct cxx_bool_constant : std::false_type {};")
        }
        _ if CPP_BOOL_CONSTANT_CALL_LINE.is_match(t) => {
            replace(lines[i], &CPP_BOOL_CONSTANT_CALL, b"bool_constant<true>");
            return i;
        }
        _ if starts(b"(void)") && t.ends_with(b"{};") => Some(b"(void)0;"),
        _ if starts(b"template struct ") || CPP_GTEST_POINTER_TEMPLATE_DEFAULT.is_match(t) => {
            Some(b"")
        }
        _ if contains(b"::operator bool()") => Some(b"bool op() {"),
        _ if starts(b"if (auto ") && call_end(t, 3).is_some() => Some(if contains(b"{") {
            b"if (true) {"
        } else {
            b"if (true)"
        }),
        _ if starts(b": std::conditional<") => Some(b": std::true_type {};"),
        _ if contains(b"->*") && !CPP_MEMBER_POINTER_DECLTYPE.is_match(t) => {
            Some(b"auto call_result = call();")
        }
        _ if CPP_ENABLE_IF_TYPE_POINTER_PARAM_LINE.is_match(t) => Some(b"int* enabler"),
        _ if CPP_ENABLE_IF_TYPE_POINTER_TEMPLATE_DEFAULT_LINE.is_match(t) => {
            Some(b"typename = void>")
        }
        _ => None,
    };
    if let Some(value) = single {
        rewrite(lines[i], value);
        return i;
    }
    if starts(b"extern template ") || starts(b"template class ") {
        let end = lines[i..]
            .iter()
            .position(|l| l.contains(&b';'))
            .map_or(lines.len() - 1, |j| i + j);
        for line in &mut lines[i..=end] {
            line.fill(b' ');
        }
        return end;
    }
    if !starts(b"GMOCK_KIND_OF_(")
        && !starts(b"GMOCK_FLAG(")
        && !CPP_ANNOTATION_MACRO
            .find(t)
            .is_some_and(|m| m.start() == 0 && t.get(m.end()) == Some(&b' '))
        && (CPP_STATEMENT_MACRO_LINE.is_match(t)
            || CPP_NO_ARG_GTEST_MACRO_LINE.is_match(t)
            || BLANK_MACRO.is_match(t)
            || CPP_ANNOTATION_FUNCTION_LIKE_MACRO.is_match(t) && !t.contains(&b')'))
    {
        let statement = CPP_STATEMENT_REPLACEMENT_MACRO_LINE.is_match(t);
        let mut end = balanced_end(lines, i);
        while end + 1 < lines.len()
            && (lines[end + 1].trim_ascii().starts_with(b"<<")
                || lines[end + 1].trim_ascii().starts_with(b"."))
        {
            end += 1;
        }
        rewrite(lines[i], if statement { b"0;" } else { b"" });
        for line in &mut lines[i + 1..=end] {
            line.fill(b' ');
        }
        return end;
    }
    if CPP_TEST_MACRO.is_match(t)
        || CPP_DOCTEST_CONTROL_MACRO.is_match(t)
        || starts(b"SECTION(")
        || starts(b"SUBCASE(")
    {
        let test = CPP_TEST_MACRO.is_match(t);
        let end = balanced_end(lines, i);
        let inline = call_end(lines[i], find(lines[i], b"(").unwrap_or(0))
            .and_then(|pos| find(&lines[i][pos..], b"{").map(|off| pos + off));
        let upto = inline.unwrap_or(lines[i].len());
        rewrite(
            &mut lines[i][..upto],
            if !test {
                b"if (true)"
            } else if inline.is_some() || i != end {
                b"void test_macro()"
            } else {
                b"void test_macro();"
            },
        );
        for line in &mut lines[i + 1..=end] {
            line.fill(b' ');
        }
        return end;
    }
    if let Some(start) = find(lines[i], b"-> decltype(") {
        if let Some(end) = call_end(lines[i], start + 11) {
            fill(&mut lines[i][start..end], b"-> void");
        } else {
            let end = balanced_end(lines, i);
            let block = lines[i].contains(&b'{')
                || lines
                    .get(end + 1)
                    .is_some_and(|l| l.trim_ascii().starts_with(b"{"));
            fill(
                &mut lines[i][start..],
                if block { b"-> void" } else { b"-> void;" },
            );
            for l in &mut lines[i + 1..=end] {
                l.fill(b' ');
            }
            return end;
        }
    }
    let line = &mut *lines[i];
    for (a, b) in [
        (&b"FMT_TRY"[..], &b"try"[..]),
        (b"FMT_CATCH", b"catch"),
        (b"using typename ", b"using "),
        (b"std::strong_ordering", b"bool"),
        (b" <=> ", b" < "),
        (b"NLOHMANN_BASIC_JSON_TPL", b"BasicJsonType"),
        (b"JSON_INLINE_VARIABLE", b"inline"),
        (b"JSON_NO_UNIQUE_ADDRESS", b""),
        (b"double long", b"long double"),
        (b"char signed", b"signed char"),
        (b"char unsigned", b"unsigned char"),
        (b"short unsigned", b"unsigned short"),
        (b"long long unsigned", b"unsigned long long"),
        (b"long unsigned", b"unsigned long"),
    ] {
        swap(line, a, b);
    }
    cpp_calls(line);
    cpp_replacements(line);
    replace(line, &CPP_ANNOTATION_MACRO, b"");
    i
}

fn libcxx_checks(src: &mut [u8]) {
    pattern!(
        CHECK,
        r"(?m)^[ \t]*_LIBCPP_REQUIRE_CPP17_OUTPUT_ITERATOR\([^;{}]*\);"
    );
    for r in CHECK.find_iter(src).map(|m| m.range()).collect::<Vec<_>>() {
        let text = &mut src[r];
        if call_end(text, 0) == Some(text.len() - 1) {
            for b in text {
                if !matches!(*b, b'\r' | b'\n' | b';') {
                    *b = b' '
                }
            }
        }
    }
}
fn libcxx_line(line: &mut [u8]) {
    pattern!(
        ANNOTATION,
        r"\b_LIBCPP_(?:(?:HIDE|EXPORTED)_FROM_ABI|CONSTEXPR(?:_SINCE_CXX[0-9]+)?|DEPRECATED_IN_CXX[0-9]+|ALWAYS_INLINE|LIFETIMEBOUND|NO_UNIQUE_ADDRESS|NODEBUG)\b"
    );
    pattern!(NOEXCEPT, r"\b_NOEXCEPT_?\b");
    pattern!(
        ALIGN,
        r"\b_LIBCPP_ALIGNOF\(\w+\)\s*>=\s*_LIBCPP_ALIGNOF\(\w+\)"
    );
    pattern!(
        TAG,
        r"\btypename\s+(?:std::)?\w+<\w+>::(?:template\s+)?\w+(?:<\w+>)?\s*\(\s*\)"
    );
    match line.trim_ascii() {
        b"_LIBCPP_BEGIN_NAMESPACE_STD" => return rewrite(line, b"namespace std {"),
        b"_LIBCPP_END_NAMESPACE_STD" => return rewrite(line, b"}"),
        b"_LIBCPP_PUSH_MACROS" | b"_LIBCPP_POP_MACROS" => return line.fill(b' '),
        _ => {}
    }
    replace(line, &ANNOTATION, b"");
    replace(line, &NOEXCEPT, b"noexcept");
    for r in ALIGN.find_iter(line).map(|m| m.range()).collect::<Vec<_>>() {
        let value = String::from_utf8_lossy(&line[r.clone()]).replace("_LIBCPP_ALIGNOF", "alignof");
        fill(&mut line[r], format!("({value})").as_bytes());
    }
    for start in TAG.find_iter(line).map(|m| m.start()).collect::<Vec<_>>() {
        line[start..start + 8].fill(b' ');
    }
}

#[test]
fn fmt_diagnostic_prefix_preserves_the_following_declaration() {
    let src = br#"#define FMT_MSC_WARNING(...) __pragma(warning(__VA_ARGS__))
#define FMT_GCC_PRAGMA(arg) _Pragma(arg)
FMT_GCC_PRAGMA("GCC optimize(\"Og\")")
struct Entry {
  FMT_MSC_WARNING(suppress : 4251)
  int read() { return 42; }
};
FMT_MSC_WARNING(suppress : 4566) int answer() { return 42; }
"#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            id: "file:notes.cpp".into(),
            path: "notes.cpp".into(),
            content: src.to_vec(),
            language: "C++".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = &inv.files[0].symbols;
    assert!(symbols
        .iter()
        .any(|s| s.qualified_name == "Entry.read" && s.start_line == 6));
    assert!(symbols
        .iter()
        .any(|s| s.name == "answer" && s.start_line == 8));
    assert!(!symbols.iter().any(|s| s.name == "suppress"));
    for text in [
        r#"FMT_GCC_PRAGMA("GCC )") int run();"#,
        "FMT_MSC_WARNING(suppress: 1234) int run();",
    ] {
        let mut line = text.as_bytes().to_vec();
        cpp_calls(&mut line);
        assert_eq!(line.trim_ascii(), b"int run();");
    }
    for text in [
        r#"log("FMT_MSC_WARNING(suppress: 4251)");"#,
        "FMT_MSC_WARNING(x);",
        "FMT_GCC_PRAGMA(dynamic)",
    ] {
        let mut line = text.as_bytes().to_vec();
        cpp_calls(&mut line);
        assert_eq!(line, text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comment_close_does_not_resume_a_directive() {
        let input = b"#define M \\\n /* comment\n */ \\\nint x;\n";
        let masked = mask(input, false);
        assert!(masked.ends_with(b"\nint x;\n"));
        assert!(!masked.contains(&b'/'));
    }
}
