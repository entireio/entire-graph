//! Structural Verilog/SystemVerilog parser. Keep original offsets and match
//! declaration boundaries without expanding macros or elaborating parameters.
use super::*;
use crate::next::pattern::bytes::Regex;
use std::collections::HashMap;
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

fn header(tokens: &[Token<'_>], i: usize, kind: &str) -> Option<(usize, usize, Option<usize>)> {
    let mut j = i + 1;
    if matches!(tokens.get(j)?.text, "automatic" | "static") {
        j += 1;
    }
    let mut name = j;
    // A return type may include package qualification and packed dimensions.
    // Skip balanced groups to find the last identifier before the ports.
    let mut ports = None;
    let mut importing = false;
    loop {
        let t = tokens.get(j)?;
        match t.text {
            // A package_import_declaration in a module/interface header
            // owns its semicolon. Ports and parameters may still follow.
            "import" if matches!(kind, "module" | "interface") => importing = true,
            ";" if importing => importing = false,
            ";" => return identifier(tokens[name].text).then_some((name, j, ports)),
            // A #(...) group parameterizes the return type. The
            // following identifier is still part of the declaration.
            "(" if tokens[j - 1].text != "#" => ports = Some(j),
            word if ports.is_none() && matches!(kind, "function" | "task") && identifier(word) => {
                name = j
            }
            _ => {}
        }
        j = t.after;
    }
}

fn member(
    owner: &str,
    kind: &str,
    first: Token<'_>,
    name: Token<'_>,
    last: Token<'_>,
    signature: String,
) -> Entity {
    Entity {
        kind: kind.into(),
        name: format!("{owner}.{}", name.text),
        name_line: name.line,
        start_line: first.line,
        end_line: last.line,
        source_start_byte: first.start,
        source_end_byte: last.start + last.text.len(),
        body_hash: hash(&signature),
        signature,
        ..Default::default()
    }
}

fn direction(word: &str, language: &str) -> bool {
    matches!(word, "input" | "output" | "inout") || word == "ref" && language == "SystemVerilog"
}

// Skip balanced (* ... *) attributes, including their nested expressions.
// They decorate one port and are not part of the inherited type.
fn after_attributes(ts: &[Token<'_>], mut i: usize, end: usize) -> usize {
    while i < end
        && ts[i].text == "("
        && ts[i].after >= i + 5
        && ts[i].after <= end
        && ts[i + 1].text == "*"
        && ts[ts[i].after - 2].text == "*"
    {
        i = ts[i].after;
    }
    i
}

// Interface ports have no direction keyword. In "input Bus value",
// Bus is a data type even if an interface has the same spelling.
fn port_type<'a>(prefix: &[Token<'a>]) -> Option<&'a str> {
    match prefix {
        [ty] if identifier(ty.text) && !direction(ty.text, "SystemVerilog") => Some(ty.text),
        [ty, dot, port] if identifier(ty.text) && dot.text == "." && identifier(port.text) => {
            Some(ty.text)
        }
        _ => None,
    }
}

// A non-ANSI header can expose a signal under multiple external names.
// Each entry is either a plain reference or the start of a .name(signal).
#[derive(Default)]
struct PendingPorts<'a> {
    names: HashMap<&'a str, Vec<Option<usize>>>,
    scope: PortScope,
}

// A bit or part select still has one declaration. Concatenations and
// other expressions cannot inherit a direction from just one operand.
fn port_signal<'a>(ts: &[Token<'a>], open: usize, end: usize) -> Option<&'a str> {
    if end < open + 3 || ts[open].text != "(" || ts[open].after != end || ts[end - 1].text != ")" {
        return None;
    }
    let signal = ts[open + 1].text;
    let mut i = open + 2;
    while i < end - 1 {
        let select = ts[i];
        if select.text != "[" || select.after < i + 3 || ts[select.after - 1].text != "]" {
            return None;
        }
        i = select.after;
    }
    (i == end - 1 && identifier(signal)).then_some(signal)
}

// Split only at declaration-level commas. A name inherits the previous
// prefix until a new direction or type starts a declaration. In a non-ANSI
// header the bare names are completed by declarations in the module body.
fn ports<'a>(
    file: &File,
    ts: &[Token<'a>],
    range: std::ops::Range<usize>,
    owner: usize,
    entities: &mut Vec<Entity>,
    pending: &mut PendingPorts<'a>,
    in_header: bool,
) {
    let mut prefix = String::new();
    let mut interface = None;
    let mut start = range.start;
    while start < range.end {
        let mut end = start;
        let mut name = None;
        let mut default = false;
        while end < range.end && ts[end].text != "," {
            let t = ts[end];
            default |= t.text == "=";
            if !default && identifier(t.text) {
                name = Some(end);
            }
            end = t.after;
        }
        let first = after_attributes(ts, start, end);
        start = end + 1;
        let Some(n) = name else { continue };
        let id = ts[n];
        if first > n || direction(id.text, &file.language) || end > range.end {
            continue;
        }
        if ts[first].text == "." {
            if in_header && n == first + 1 {
                if let Some(signal) = port_signal(ts, n + 1, end) {
                    pending.names.entry(signal).or_default().push(Some(first));
                }
            }
            continue;
        }
        if n > first {
            prefix = normalize(&String::from_utf8_lossy(
                &file.content[ts[first].start..id.start],
            ));
            if file.language == "SystemVerilog" {
                interface = port_type(&ts[first..n]);
            }
        } else if in_header && prefix.is_empty() {
            pending.names.entry(id.text).or_default().push(None);
            continue;
        }
        let mut record = |alias: Option<usize>| {
            let (begin, name, suffix, last) = match alias {
                Some(dot) => (ts[dot], ts[dot + 1], ts[dot], ts[ts[dot + 2].after - 1]),
                None => (ts[first], id, id, ts[end - 1]),
            };
            let declaration = normalize(&String::from_utf8_lossy(
                &file.content[suffix.start..last.start + last.text.len()],
            ));
            let mut port = member(
                &entities[owner].name,
                "port",
                begin,
                name,
                last,
                format!("{prefix} {declaration}"),
            );
            // An alias has a header source span, but its type is declared
            // later in the body. Retain the internal signal for that lookup.
            port.signature_types = interface.map(|ty| {
                let signal = if alias.is_some() { id.text } else { "" };
                Box::new((ty.to_owned(), signal.to_owned()))
            });
            entities.push(port);
        };
        if in_header {
            record(None);
        } else if let Some(names) = pending.names.remove(id.text) {
            names.into_iter().for_each(record);
        }
    }
}

// A parameter override belongs to the whole declaration. Each instance
// has its own name, optional dimensions and balanced connection list.
pub(crate) fn instance_list(
    ts: &[Token<'_>],
    ty: usize,
    language: &str,
) -> Option<Vec<(usize, usize)>> {
    let word = ts[ty].text;
    // A procedural keyword followed by a call is not a type and a name.
    // A block label can also immediately precede a call without a semicolon.
    if !identifier(word)
        || matches!(
            ts.get(ty.wrapping_sub(1)).map(|t| t.text),
            // A conditional directive owns its macro name. The next
            // statement may start with a task call on the following line.
            Some("." | "::" | "#" | "@" | "`ifdef" | "`ifndef" | "`elsif" | "`undef")
        )
    {
        return None;
    }
    if ty >= 2
        && ts[ty - 1].text == ":"
        && matches!(
            ts[ty - 2].text,
            "begin" | "end" | "fork" | "join" | "join_none" | "join_any" | "endgenerate"
        )
    {
        return None;
    }
    match word {
        // Reject the keyword in "default disable iff", not every token
        // after default. A generate case can omit the colon before a cell.
        "initial" | "always" | "begin" | "end" | "else" | "forever" | "fork" | "join"
        | "assign" | "generate" | "endgenerate" | "endcase" | "function" | "task" | "disable"
        | "default" => return None,
        // Assertions also occur in .v files. Keep ordinary Verilog uses of
        // property and sequence as module or instance identifiers.
        "assert" | "assume" | "cover" | "restrict"
            if matches!(ts.get(ty + 1)?.text, "property" | "sequence") =>
        {
            return None
        }
        // These words are legal identifiers in plain Verilog.
        "always_comb" | "always_ff" | "always_latch" | "final" | "join_any" | "join_none"
        | "return" | "assert" | "assume" | "cover" | "restrict" | "modport" | "property"
        | "sequence" | "typedef" | "virtual" | "extern" | "do" | "covergroup" | "checker"
            if language == "SystemVerilog" =>
        {
            return None
        }
        _ => {}
    }
    let mut j = ty + 1;
    if ts.get(j)?.text == "#" && ts.get(j + 1)?.text == "(" {
        j = ts[j + 1].after;
    }
    let mut list = Vec::new();
    loop {
        let name = j;
        if !identifier(ts.get(j)?.text) {
            return None;
        }
        j += 1;
        while ts.get(j)?.text == "[" {
            j = ts[j].after;
        }
        if ts[j].text != "(" || ts[j].after <= j + 1 {
            return None;
        }
        j = ts[j].after;
        list.push((name, j - 1));
        match ts.get(j)?.text {
            ";" => return Some(list),
            "," => j += 1,
            _ => return None,
        }
    }
}

// Modules, interfaces, classes and subroutines already have their own
// owners. Track the other blocks so a local declaration cannot consume a
// pending port, either here or when resolving an alias from a cached header.
#[derive(Default)]
pub(crate) struct PortScope {
    depth: usize,
}

fn closes_block(word: &str) -> bool {
    matches!(
        word,
        "end"
            | "join"
            | "join_any"
            | "join_none"
            | "endcase"
            | "endgenerate"
            | "endprogram"
            | "endchecker"
            | "endclocking"
            | "endgroup"
            | "endproperty"
            | "endsequence"
            | "endspecify"
    )
}

impl PortScope {
    // Visit tokens in source order, skipping the contents of paired delimiters.
    pub(crate) fn at_module_level(&mut self, ts: &[Token<'_>], i: usize) -> bool {
        let word = |index: usize| ts.get(index).map_or("", |t| t.text);
        match ts[i].text {
            "fork" if matches!(word(i.wrapping_sub(1)), "disable" | "wait") => {}
            // An assertion uses property/sequence followed by a group.
            "property" | "sequence" if word(i + 1) == "(" => {}
            // A default clocking reference has no body.
            "clocking" if word(i + 2) == ";" => {}
            "begin" | "fork" | "case" | "casex" | "casez" | "randcase" | "generate" | "program"
            | "checker" | "clocking" | "covergroup" | "property" | "sequence" | "randsequence"
            | "specify" => self.depth += 1,
            word if closes_block(word) => self.depth = self.depth.saturating_sub(1),
            _ => {}
        }
        self.depth == 0
    }
}

fn follows_module_item(prefix: &[Token<'_>]) -> bool {
    let (end, labeled) = match prefix {
        [.., end, colon, label] if colon.text == ":" && identifier(label.text) => (end.text, true),
        [.., prev] => (prev.text, false),
        [] => return false,
    };
    match end {
        ";" | "endcase" | "endgenerate" | "endspecify" => !labeled,
        "endmodule" | "endinterface" | "endclass" | "endfunction" | "endtask" => true,
        _ => closes_block(end),
    }
}

// Non-ANSI interface declarations have no direction keyword. Require a
// header name in the declarator position, not a reference in an expression
// or an ordinary net redeclaration that could precede its direction.
pub(crate) fn interface_declaration<'a>(ts: &[Token<'a>], i: usize) -> Option<Vec<&'a str>> {
    if !follows_module_item(&ts[..i]) {
        return None;
    }
    let i = after_attributes(ts, i, ts.len());
    let ty = ts.get(i)?;
    if !identifier(ty.text)
        || matches!(
            ty.text,
            "wire"
                | "uwire"
                | "wand"
                | "wor"
                | "tri"
                | "tri0"
                | "tri1"
                | "triand"
                | "trior"
                | "trireg"
                | "supply0"
                | "supply1"
                | "interconnect"
                | "reg"
                | "logic"
                | "bit"
                | "byte"
                | "shortint"
                | "int"
                | "longint"
                | "integer"
                | "time"
                | "shortreal"
                | "real"
                | "realtime"
                | "string"
                | "chandle"
                | "event"
                | "var"
                | "typedef"
                | "assign"
        )
    {
        return None;
    }
    let mut name = if ts.get(i + 1)?.text == "." {
        i + 3
    } else {
        i + 1
    };
    port_type(ts.get(i..name)?)?;
    let mut signals = Vec::new();
    loop {
        let signal = ts.get(name)?.text;
        if !identifier(signal) {
            return None;
        }
        signals.push(signal);
        let mut end = name + 1;
        while ts.get(end)?.text == "[" {
            end = ts[end].after;
        }
        match ts[end].text {
            ";" => return Some(signals),
            "," => name = end + 1,
            _ => return None,
        }
    }
}

fn design_item<'a>(
    file: &File,
    ts: &[Token<'a>],
    i: usize,
    owner: usize,
    pending: &mut PendingPorts<'a>,
    entities: &mut Vec<Entity>,
) -> Option<usize> {
    if !pending.names.is_empty()
        && (file.language != "SystemVerilog" || pending.scope.at_module_level(ts, i))
        && (direction(ts[i].text, &file.language)
            || file.language == "SystemVerilog"
                && interface_declaration(ts, i)
                    .is_some_and(|names| names.iter().any(|name| pending.names.contains_key(name))))
    {
        let mut end = i;
        while ts.get(end)?.text != ";" {
            end = ts[end].after;
        }
        ports(file, ts, i..end, owner, entities, pending, false);
        return Some(end + 1);
    }
    let instances = instance_list(ts, i, &file.language)?;
    let prefix = normalize(&String::from_utf8_lossy(
        &file.content[ts[i].start..ts[instances.first()?.0].start],
    ));
    let mut after = i;
    for (n, end) in instances {
        let name = ts[n];
        let last = ts[end];
        let declaration = normalize(&String::from_utf8_lossy(
            &file.content[name.start..last.start + last.text.len()],
        ));
        // Only the first instance owns the shared type and parameter group.
        entities.push(member(
            &entities[owner].name,
            "instance",
            ts[after],
            name,
            last,
            format!("{prefix} {declaration}"),
        ));
        after = end + 2;
    }
    Some(after)
}

pub(crate) fn parse(file: &File) -> Parsed {
    let src = &file.content;
    let (tokens, mut error) = tokens(src);
    let mut parsed = Parsed::default();
    let mut stack = Vec::<(usize, PendingPorts<'_>)>::new();
    let mut i = 0;
    while i < tokens.len() {
        let start = tokens[i];
        let prev = if i > 0 { tokens[i - 1].text } else { "" };
        let kind = match start.text {
            "macromodule" => "module",
            // In a named assertion body, "not f()" calls f. A module item
            // of the same shape can declare a gate. Skip the body only in
            // this declaration pass so the resolver still sees every call.
            "property" | "sequence"
                if file.language == "SystemVerilog"
                    && tokens.get(i + 1).is_some_and(|t| identifier(t.text)) =>
            {
                let mut closed = false;
                i += 2;
                while let Some(token) = tokens.get(i) {
                    // Recover at the enclosing declaration if the closer is missing.
                    if matches!(token.text, "endmodule" | "endinterface" | "endpackage") {
                        break;
                    }
                    i = token.after;
                    if token.text.strip_prefix("end") == Some(start.text) {
                        closed = true;
                        break;
                    }
                }
                error |= !closed;
                continue;
            }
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
                if let Some((index, _)) = stack.pop() {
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
                if let Some((owner, pending)) = stack.last_mut() {
                    if matches!(
                        parsed.entities[*owner].kind.as_str(),
                        "module" | "interface"
                    ) {
                        if let Some(after) =
                            design_item(file, &tokens, i, *owner, pending, &mut parsed.entities)
                        {
                            i = after;
                            continue;
                        }
                    }
                }
                i = start.after;
                continue;
            }
        };
        let Some((name_index, end, port_list)) = header(&tokens, i, kind) else {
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
        let mut qualified = stack.last().map_or_else(String::new, |(owner, _)| {
            format!("{}.", parsed.entities[*owner].name)
        });
        for index in (first..name_index).step_by(2) {
            qualified.push_str(tokens[index].text);
            qualified.push('.');
        }
        qualified.push_str(name.text);
        let index = parsed.entities.len();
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
        let mut pending = PendingPorts::default();
        if matches!(kind, "module" | "interface") {
            if let Some(open) = port_list {
                let close = tokens[open].after - 1;
                ports(
                    file,
                    &tokens,
                    open + 1..close,
                    index,
                    &mut parsed.entities,
                    &mut pending,
                    true,
                );
            }
        }
        stack.push((index, pending));
    }
    // Direction declarations can complete header aliases out of order,
    // even after a task or an instance. Lexical ownership follows spans.
    parsed.entities.sort_by_key(|e| e.source_start_byte);
    if error || !stack.is_empty() {
        parsed.failures.push(diagnostic(
            &file.path,
            "E_PARSE_ERROR",
            "malformed HDL declaration, literal or delimiter".into(),
        ));
    }
    parsed
}
