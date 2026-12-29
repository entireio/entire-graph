//! EJS scriptlets share a scope across markup, while HTML scripts run in
//! the browser. Give each parser a view with original byte and line offsets.
use super::{
    components::{script_type, ScriptType},
    vue,
};
use crate::model::*;
use crate::syntax::{diagnostic, parse as javascript};

fn blank(bytes: &mut [u8]) {
    for b in bytes {
        if !matches!(*b, b'\r' | b'\n') {
            *b = b' ';
        }
    }
}

pub(crate) fn parse(path: &str, src: &[u8]) -> Parsed {
    parse_views(path, src, crate::next::selected("EJS"))
}

fn parse_views(path: &str, src: &[u8], calls: bool) -> Parsed {
    let text = String::from_utf8_lossy(src);
    let mut html = text.as_bytes().to_vec();
    let mut script = html.clone();
    blank(&mut script);
    let mut result = Parsed::default();
    let mut pos = 0;
    while let Some(offset) = text[pos..].find("<%") {
        let start = pos + offset;
        pos = start + 2;
        let flag = text.as_bytes().get(pos);
        if flag == Some(&b'%') {
            pos += 1; // <%% emits literal text
            continue;
        }
        let Some(close) = text[pos..].find("%>").map(|i| pos + i) else {
            result.failures.push(diagnostic(
                path,
                "E_PARSE_ERROR",
                "unterminated EJS tag".into(),
            ));
            blank(&mut html[start..]);
            break;
        };
        blank(&mut html[start..close + 2]);
        let output = matches!(flag, Some(b'=' | b'-'));
        let begin = pos + usize::from(output || flag == Some(&b'_'));
        pos = close + 2;
        if flag == Some(&b'#') {
            continue;
        }
        let end = close - usize::from(matches!(text.as_bytes()[close - 1], b'-' | b'_'));
        if end <= begin {
            continue;
        }
        script[begin..end].copy_from_slice(&text.as_bytes()[begin..end]);
        // CR ends a JavaScript line comment without advancing Tree-sitter's
        // LF-based source row. Separate adjacent tags even on the same line.
        script[start] = b';';
        script[close] = b'\r';
        if output {
            // EJS strips one trailing semicolon before wrapping an output
            // expression. Keep its byte slot so the call evidence stays put.
            if calls {
                let body = script[begin..end].trim_ascii_end();
                if body.last() == Some(&b';') {
                    let last = begin + body.len() - 1;
                    script[last] = b' ';
                }
            }
            script[start + 1] = b'(';
            script[close + 1] = b')';
            // Stand in for a value interpolated into a browser script.
            html[start] = b'0';
        }
    }
    let extract = |result: &mut Parsed, src: &[u8], browser: bool| {
        if !src.trim_ascii().is_empty() {
            let mut parsed = if calls {
                crate::syntax::js_scopes::ejs_calls::parse(
                    path,
                    src,
                    &mut result.component_calls,
                    !browser,
                )
            } else {
                javascript(path, "JavaScript", src)
            };
            if !browser {
                result.module_sites = parsed.module_sites.take();
            }
            for entity in &mut parsed.entities {
                entity.ejs_browser = browser;
            }
            result.entities.append(&mut parsed.entities);
            result.failures.append(&mut parsed.failures);
            result.warnings.append(&mut parsed.warnings);
        }
    };
    extract(&mut result, &script, false);
    blank(&mut script);
    let html = String::from_utf8_lossy(&html);
    pos = 0;
    while let Some(offset) = html[pos..].find('<') {
        pos += offset;
        if html[pos..].starts_with("<!--") {
            pos = vue::comment(&html, pos);
            continue;
        }
        let Some((name, attrs, end)) = vue::tag(&html, pos) else {
            pos += 1;
            continue;
        };
        pos = end;
        let name = name.to_ascii_lowercase();
        if !vue::raw_text(&name) {
            continue;
        }
        let Some(close) = vue::raw_text_close(&html, &name, end) else {
            if name == "script" {
                result.failures.push(diagnostic(
                    path,
                    "E_PARSE_ERROR",
                    "unterminated script element".into(),
                ));
            }
            break;
        };
        pos = close.end;
        if name == "script" && is_javascript(attrs) {
            script[end..close.start].copy_from_slice(&html.as_bytes()[end..close.start]);
            script[close.start..close.start + 2].copy_from_slice(b"\r;");
        }
    }
    extract(&mut result, &script, true);
    result.entities.sort_by_key(|e| e.source_start_byte);
    result
}

fn is_javascript(attrs: &str) -> bool {
    vue::attributes().captures_iter(attrs).all(|a| {
        if !a[1].eq_ignore_ascii_case("type") {
            return true;
        }
        let ty = (2..=4).find_map(|i| a.get(i)).map_or("", |m| m.as_str());
        matches!(script_type(ty), Some(ScriptType::JavaScript))
    })
}

#[test]
fn ejs_calls_stay_in_their_lexical_view() {
    let src = r#"<% function east() { return 1; } %>
    <p>east()</p>
    <% function pickup() { return east(); }
       function masked(east) { east(); }
       function server() { west(); }
       function nested() { return () => east(); }
       function other() { obj.east(); /* east() */ }
       function changed() { return swap(); }
       function swap() {} swap = other;
    %>
    <script>
    function west() { return 2; }
    function deliver() { return west(); }
    function browser() { east(); }
    </script>"#;
    let parsed = parse_views("view.ejs", src.as_bytes(), true);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let start = |name: &str| {
        parsed
            .entities
            .iter()
            .find(|e| e.name == name)
            .unwrap()
            .source_start_byte
    };
    assert_eq!(
        parsed.component_calls,
        [
            (start("pickup"), start("east"), 3),
            (start("deliver"), start("west"), 13),
        ]
    );
}

#[test]
fn ejs_static_methods_have_one_class_and_one_view() {
    let src = r#"<%
    class East { static choose() { return 1; } get color() { return 3; } }
    class West { static choose() { return 2; } }
    function pickup() { return East.choose(); }
    function deliver() { return West.choose(); }
    function shadow(East) { return East.choose(); }
    class Changed { static choose() {} }
    Changed.choose = arbitrary;
    function replaced() { Changed.choose(); }
    class Instance { choose() {} }
    function plain() { Instance.choose(); }
    %>
    <script> function browser() { East.choose(); } </script>"#;
    let parsed = parse_views("view.ejs", src.as_bytes(), true);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let start = |line| {
        parsed
            .entities
            .iter()
            .find(|e| e.start_line == line && matches!(e.kind.as_str(), "function" | "method"))
            .expect("method or caller")
            .source_start_byte
    };
    assert_eq!(
        parsed.component_calls,
        [(start(4), start(2), 4), (start(5), start(3), 5)]
    );
}

#[test]
fn ejs_fresh_receivers_require_an_unmodified_class_and_instance() {
    let src = r#"<%
    class East { choose() {} }
    class West { choose() {} }
    function pickup() { const r = new East(); return r.choose(); }
    function deliver() { let r = new West(); r.choose(); }
    function altered() { const r = new West(); r.choose = other; r.choose(); }
    function shadow(East) { const r = new East(); return r.choose(); }
    class Swap { constructor() { return new West(); } choose() {} }
    function swap() { const r = new Swap(); return r.choose(); }
    class Changed { choose() {} }
    Changed.prototype.choose = arbitrary;
    function replaced() { const r = new Changed(); r.choose(); }
    %>"#;
    let parsed = parse_views("view.ejs", src.as_bytes(), true);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let calls: Vec<_> = parsed
        .component_calls
        .iter()
        .map(|&(_, to, line)| {
            let method = parsed
                .entities
                .iter()
                .find(|e| e.source_start_byte == to && e.kind == "method")
                .expect("instance method");
            (line, method.start_line)
        })
        .collect();
    assert_eq!(calls, [(4, 2), (5, 3)]);
}

#[test]
fn ejs_static_includes_only_use_unshadowed_server_calls() {
    let includes = |src: &str| {
        let parsed = parse_views("views/page.ejs", src.as_bytes(), true);
        assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
        let mut targets: Vec<_> = parsed
            .module_sites
            .into_iter()
            .flat_map(|s| s.imports)
            .map(|i| i.spec)
            .collect();
        targets.sort();
        targets
    };
    let source = r#"<%- include('./layout.ejs', { body: include('parts/body') }); %>
<%= include('../footer'); -%>
<%# include('comment') %>
<% include(data); include('path' + thing); include('/root'); other.include('remote'); %>
<script>include('browser')</script>"#;
    assert_eq!(
        includes(source),
        ["../footer.ejs", "./layout.ejs", "parts/body.ejs"]
    );
    let nested = parse_views(
        "page.ejs",
        b"<% rows.forEach(function(row) { echo(include('part', {row})); }); %>",
        true,
    );
    let sites = nested.module_sites.expect("include in callback");
    assert_eq!(sites.imports[0].spec, "part.ejs");
    assert!(sites.imports[0].deferred.is_some());
    assert!(includes("<% const include = other; include('hidden'); %>").is_empty());
    assert!(includes("<% include = other; include('assigned'); %>").is_empty());
    assert!(includes("<% function local(include) { include('hidden'); } %>").is_empty());
}
