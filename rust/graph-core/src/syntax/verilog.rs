//! Structural Verilog/SystemVerilog parser. Keep original offsets and match
//! declaration boundaries without expanding macros or elaborating parameters.
use super::*;
use regex::bytes::Regex;
use std::sync::LazyLock;

// Comments, strings, numeric constants and continued macro definitions are
// indivisible. HDL also uses apostrophes in casts.
fn lexer() -> Regex {
    Regex::new(
        r#"(?sx-u)
        //[^\n]*
        | /\*.*?(?:\*/|\z)
        | "(?:\\.|[^"\\])*(?:"|\z)
        | [0-9_]*'[sS]?[bBoOdDhH][0-9a-fA-FxXzZ_?]+
        | `define\b(?:\\\r?\n|[^\n])*
        | [`$a-zA-Z_][\w$]*
        | \\\S+
        | [0-9][\w$]*
        | ::
        | \S
    "#,
    )
    .unwrap()
}

#[derive(Clone, Copy)]
pub(crate) struct Token<'a> {
    pub text: &'a str,
    pub start: usize,
    pub line: usize,
    pub after: usize,
}

pub(crate) fn identifier(word: &str) -> bool {
    word.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'\\'))
}

pub(crate) fn tokens(src: &[u8]) -> (Vec<Token<'_>>, bool) {
    let mut out = Vec::<Token>::new();
    let mut stack = Vec::new();
    let mut error = false;
    let (mut last, mut line) = (0, 1);
    static TOKEN: LazyLock<Regex> = LazyLock::new(lexer);
    for m in TOKEN.find_iter(src) {
        let text = std::str::from_utf8(m.as_bytes()).unwrap_or("?");
        if text.starts_with("/*") {
            error |= !text.ends_with("*/");
            continue;
        }
        if text.starts_with("`define") || text.starts_with("//") {
            continue;
        }
        error |= text.starts_with('"') && (text.len() == 1 || !text.ends_with('"'));
        line += src[last..m.start()].iter().filter(|&&b| b == b'\n').count();
        last = m.start();
        let i = out.len();
        match text {
            "(" | "[" | "{" => stack.push((text, i)),
            ")" | "]" | "}" => {
                if let Some((open, j)) = stack.pop() {
                    error |= !matches!((open, text), ("(", ")") | ("[", "]") | ("{", "}"));
                    out[j].after = i + 1;
                } else {
                    error = true;
                }
            }
            _ => {}
        }
        out.push(Token {
            text,
            start: m.start(),
            line,
            after: i + 1,
        });
    }
    (out, error || !stack.is_empty())
}

fn header(tokens: &[Token<'_>], i: usize, kind: &str) -> Option<(usize, usize)> {
    let mut j = i + 1;
    if matches!(tokens.get(j)?.text, "automatic" | "static") {
        j += 1;
    }
    let mut name = j;
    // A return type may include package qualification and packed dimensions.
    // Skip balanced groups to find the last identifier before the ports.
    let mut ports = false;
    let mut importing = false;
    loop {
        let t = tokens.get(j)?;
        match t.text {
            // A package_import_declaration in a module/interface header
            // owns its semicolon. Ports and parameters may still follow.
            "import" if matches!(kind, "module" | "interface") => importing = true,
            ";" if importing => importing = false,
            ";" => return identifier(tokens[name].text).then_some((name, j)),
            // A #(...) group parameterizes the return type. The
            // following identifier is still part of the declaration.
            "(" if tokens[j - 1].text != "#" => ports = true,
            word if !ports && matches!(kind, "function" | "task") && identifier(word) => name = j,
            _ => {}
        }
        j = t.after;
    }
}

pub(crate) fn parse(file: &File) -> Parsed {
    let src = &file.content;
    let (tokens, mut error) = tokens(src);
    let mut parsed = Parsed::default();
    let mut stack = Vec::<usize>::new();
    let mut i = 0;
    while i < tokens.len() {
        let start = tokens[i];
        let prev = if i > 0 { tokens[i - 1].text } else { "" };
        let kind = match start.text {
            "macromodule" => "module",
            "class"
                if prev == "typedef"
                    || (prev == "interface" && i >= 2 && tokens[i - 2].text == "typedef") =>
            {
                i += 1;
                continue;
            }
            "interface"
                if prev == "virtual" || tokens.get(i + 1).is_some_and(|t| t.text == "class") =>
            {
                i += 1;
                continue;
            }
            "module" | "primitive" | "interface" | "package" | "class" | "function" | "task" => {
                start.text
            }
            "endmodule" | "endprimitive" | "endinterface" | "endpackage" | "endclass"
            | "endfunction" | "endtask" => {
                if let Some(index) = stack.pop() {
                    let e = &mut parsed.entities[index];
                    error |= start.text[3..] != e.kind;
                    e.end_line = start.line;
                    e.source_end_byte = start.start + start.text.len();
                    let body = normalize(&String::from_utf8_lossy(
                        &src[e.source_start_byte..e.source_end_byte],
                    ));
                    e.body_hash = hash(&body);
                    e.fingerprint = hash(body.strip_prefix(&e.signature).unwrap_or(&body));
                } else {
                    error = true;
                }
                i += 1;
                continue;
            }
            _ => {
                i = start.after;
                continue;
            }
        };
        let Some((name_index, end)) = header(&tokens, i, kind) else {
            error = true;
            break;
        };
        // Keep declaration modifiers in the source span. The preceding
        // token still distinguishes a prototype from a definition.
        let mut declaration = i;
        while declaration > 0 {
            let word = tokens[declaration - 1].text;
            let modifier = match kind {
                "task" | "function" => matches!(
                    word,
                    "virtual" | "static" | "protected" | "local" | "forkjoin"
                ),
                "class" => matches!(word, "virtual" | "interface"),
                _ => false,
            };
            if !modifier {
                break;
            }
            declaration -= 1;
        }
        let start = tokens[declaration];
        let qualifier = tokens[..declaration].last().map(|t| t.text);
        // A DPI declaration may rename its C entry point before
        // 'function' or 'task'. A covergroup's with-function sample
        // clause also declares a signature without a definition.
        let alias = qualifier == Some("=")
            && tokens[..i]
                .iter()
                .rev()
                .take_while(|t| t.text != ";")
                .take(6)
                .any(|t| matches!(t.text, "\"DPI-C\"" | "\"DPI\""));
        let prototype = alias
            || qualifier == Some("with")
            || matches!(
                qualifier,
                Some("extern" | "import" | "export" | "\"DPI-C\"" | "\"DPI\"" | "context" | "pure")
            );
        i = end + 1;
        if prototype {
            continue;
        }
        if stack.len() >= 64 {
            parsed.failures.push(diagnostic(
                &file.path,
                "E_PARSE_DEPTH_EXCEEDED",
                "HDL declaration nesting exceeded 64 levels".into(),
            ));
            return parsed;
        }
        let name = tokens[name_index];
        // Scope qualifiers immediately preceding the method belong to
        // the definition, unlike a package-qualified return type.
        let mut first = name_index;
        if matches!(kind, "function" | "task") {
            while first >= 2 && tokens[first - 1].text == "::" && identifier(tokens[first - 2].text)
            {
                first -= 2;
            }
        }
        let mut qualified = stack.last().map_or_else(String::new, |&owner| {
            format!("{}.", parsed.entities[owner].name)
        });
        for index in (first..name_index).step_by(2) {
            qualified.push_str(tokens[index].text);
            qualified.push('.');
        }
        qualified.push_str(name.text);
        stack.push(parsed.entities.len());
        parsed.entities.push(Entity {
            kind: kind.into(),
            name: qualified,
            name_line: name.line,
            signature: normalize(&String::from_utf8_lossy(
                &src[start.start..tokens[end].start],
            )),
            start_line: start.line,
            end_line: start.line,
            source_start_byte: start.start,
            source_end_byte: tokens[end].start + 1,
            ..Default::default()
        });
    }
    if error || !stack.is_empty() {
        parsed.failures.push(diagnostic(
            &file.path,
            "E_PARSE_ERROR",
            "malformed HDL declaration, literal or delimiter".into(),
        ));
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v_programs_keep_inventory() {
        for source in [
            "module main\nimport os\nfn main() { println('module chip; endmodule') }",
            "// module x; endmodule\nmodule main\nfn main() {}",
            "/* module fake; endmodule */\nconst s = 'module chip; endmodule'",
        ] {
            assert!(
                !crate::inventory::verilog_source(source.as_bytes()),
                "{source}"
            );
        }
        for source in [
            "module /* comment */ chip(input clk); endmodule",
            "module chip import bus::*; (); endmodule",
            "module chip; assign n = 4'h1; endmodule",
            "primitive gate1(out,in); endprimitive",
            "task tick; endtask",
        ] {
            assert!(
                crate::inventory::verilog_source(source.as_bytes()),
                "{source}"
            );
        }
    }

    #[test]
    fn parameterized_return_types_are_not_function_names() {
        let file = File {
            path: "factory.sv".into(),
            language: "SystemVerilog".into(),
            content: b"function Box#(int) make(); return null; endfunction\nfunction pkg::Box#(.T(int)) get(int x); return null; endfunction".to_vec(),
            ..Default::default()
        };
        let parsed = parse(&file);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        assert_eq!(
            parsed
                .entities
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            ["make", "get"]
        );
    }

    #[test]
    fn method_qualifiers_are_part_of_the_signature_and_source_span() {
        for (kind, ending) in [("function int f()", "endfunction"), ("task f()", "endtask")] {
            let mut plain = None;
            for modifiers in [
                "",
                "static ",
                "virtual ",
                "local ",
                "protected ",
                "protected\n  virtual ",
            ] {
                let src = format!("virtual class C;\n  {modifiers}{kind}; {ending}\nendclass");
                let file = File {
                    path: "methods.sv".into(),
                    language: "SystemVerilog".into(),
                    content: src.as_bytes().to_vec(),
                    ..Default::default()
                };
                let parsed = parse(&file);
                assert!(parsed.failures.is_empty(), "{parsed:?}");
                assert_eq!(parsed.entities[0].signature, "virtual class C");
                let f = &parsed.entities[1];
                assert_eq!(f.name, "C.f");
                assert_eq!(f.start_line, 2);
                assert_eq!(f.name_line, if modifiers.contains('\n') { 3 } else { 2 });
                assert_eq!(f.signature, normalize(&format!("{modifiers}{kind}")));
                assert_eq!(
                    &src[f.source_start_byte..f.source_end_byte],
                    format!("{modifiers}{kind}; {ending}")
                );
                if let Some((ref body, ref fingerprint)) = plain {
                    assert_ne!(body, &f.body_hash);
                    assert_eq!(fingerprint, &f.fingerprint);
                } else {
                    plain = Some((f.body_hash.clone(), f.fingerprint.clone()));
                }
            }
        }
    }

    #[test]
    fn qualified_prototypes_leave_class_scope_intact() {
        let file = File {
            path: "driver.sv".into(),
            language: "SystemVerilog".into(),
            content: br#"virtual class Driver;
  covergroup cg with function sample(int v); endgroup
  extern virtual function void build_phase(int phase);
  extern protected task drive();
  extern static function int count();
  extern local static task reset();
  pure virtual protected task wait_for_data();
  virtual function int value(); return 1; endfunction
endclass
import "DPI-C" c_name = function int get_value();
module Board; endmodule"#
                .to_vec(),
            ..Default::default()
        };
        let parsed = parse(&file);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        let spans: Vec<_> = parsed
            .entities
            .iter()
            .map(|e| (e.name.as_str(), e.start_line, e.end_line))
            .collect();
        assert_eq!(
            spans,
            [("Driver", 1, 9), ("Driver.value", 8, 8), ("Board", 11, 11)]
        );
    }

    #[test]
    fn extern_forkjoin_task_does_not_open_an_interface_member_scope() {
        let file = File {
            path: "bus.sv".into(),
            language: "SystemVerilog".into(),
            content: b"interface Bus;
  extern forkjoin task drive();
  task sample(); endtask
endinterface
module Board; endmodule"
                .to_vec(),
            ..Default::default()
        };
        let parsed = parse(&file);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        let spans: Vec<_> = parsed
            .entities
            .iter()
            .map(|e| (e.name.as_str(), e.start_line, e.end_line))
            .collect();
        assert_eq!(
            spans,
            [("Bus", 1, 4), ("Bus.sample", 3, 3), ("Board", 5, 5)]
        );
    }

    #[test]
    fn alternative_preprocessor_branches_do_not_exhaust_declaration_depth() {
        let mut file = File {
            path: "clocks.sv".into(),
            language: "SystemVerilog".into(),
            content: (0..80)
                .map(|i| format!("module clock{i};\n`ifdef A\nalways @(posedge clk) begin\n`else\nalways @(negedge clk) begin\n`endif\nend\nendmodule\n"))
                .collect::<String>()
                .into_bytes(),
            ..Default::default()
        };
        let parsed = parse(&file);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        assert_eq!(parsed.entities.len(), 80);

        file.content.extend_from_slice(b"module broken; initial ");
        file.content.extend_from_slice(&b"begin ".repeat(128));
        let broken = parse(&file);
        assert_eq!(broken.failures.len(), 1);
        assert_eq!(broken.failures[0].code, "E_PARSE_ERROR");
    }

    #[test]
    fn forward_interface_classes_leave_the_package_scope_intact() {
        let file = File {
            path: "types.sv".into(),
            language: "SystemVerilog".into(),
            content: b"package p; typedef interface class I; interface class I; endclass endpackage module top; endmodule".to_vec(),
            ..Default::default()
        };
        let parsed = parse(&file);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        let names: Vec<_> = parsed.entities.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["p", "p.I", "top"]);
    }

    #[test]
    fn nested_declarations_and_recovery() {
        let mut file = File {
            path: "chip.sv".into(),
            language: "SystemVerilog".into(),
            content: br#"
`define FAKE module fake; endmodule
// class Ghost; endclass
package types;
  typedef class Forward;
  class Packet;
    extern function void reset();
    function automatic logic [7:0] mask(input int n);
      $display("endfunction");
      return byte'(n) | byte'(1);
    endfunction
  endclass
endpackage
"#
            .to_vec(),
            ..Default::default()
        };
        let parsed = parse(&file);
        assert!(parsed.failures.is_empty(), "{parsed:?}");
        assert_eq!(parsed.entities.len(), 3);
        let mask = &parsed.entities[2];
        assert_eq!(mask.name, "types.Packet.mask");
        assert_eq!((mask.start_line, mask.end_line), (8, 11));
        assert_eq!(
            mask.signature,
            "function automatic logic [7:0] mask(input int n)"
        );
        file.content
            .extend_from_slice(b"\nmodule broken(input clk;\n");
        let recovered = parse(&file);
        assert_eq!(recovered.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(recovered.entities[2].name, mask.name);
    }
}
