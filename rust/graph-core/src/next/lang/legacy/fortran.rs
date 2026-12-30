use super::{Binding, Scope, Source, Use};
use std::collections::HashSet;

// GNU Fortran's -fallow-leading-underscore is used by libgfortran
// itself. Apply that identifier rule to declarations and uses alike.
macro_rules! name_re {
    ($pattern:literal) => {{
        if crate::next::use_family("Fortran") {
            re!(&$pattern.replace("@name", r"[a-z_]\w*"))
        } else {
            re!(&$pattern.replace("@name", r"[a-z]\w*"))
        }
    }};
}

pub(super) fn scan(path: &str, lines: &[&str], src: &mut Source) {
    let legacy = path.to_ascii_lowercase().ends_with(".f");
    // A statement in the label columns (e.g. PROGRAM or END) indicates
    // unpadded source. In that case CALL, CHARACTER and CONTAINS are code.
    let fixed = legacy
        && lines.iter().all(|line| {
            line.trim().is_empty()
                || line.trim_start().starts_with('!')
                || line.starts_with(['c', 'C', '*'])
                || line.get(..5).is_some_and(|label| {
                    // A fixed-form continuation cannot also have a label.
                    // In "10   call foo" column 6 starts the statement.
                    label.bytes().all(|b| b.is_ascii_digit() || b == b' ')
                        && (label.trim().is_empty()
                            || matches!(line.as_bytes().get(5), None | Some(b' ' | b'0')))
                })
        });
    let mut statement = String::new();
    let mut start = 0;
    let mut continued = false;
    let mut quote = None;
    let mut last = 0;
    let mut executing = HashSet::new();
    let mut flush = |s: &mut String, start, end, src: &mut Source| {
        for part in s.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            parse_statement(part, start, end, src, &mut executing);
        }
        s.clear();
    };
    for (i, &line) in lines.iter().enumerate() {
        // Fixed form reserves 1-5 for a label, 6 for continuation and 73+
        // for sequencing. A separate C comment marker also occurs in
        // otherwise unpadded .f sources.
        if legacy
            && (line.starts_with(['*', '!'])
                || line.starts_with(['c', 'C'])
                    && (fixed || line[1..].starts_with(char::is_whitespace)))
        {
            continue;
        }
        let columns = fixed && line.is_char_boundary(6);
        let continuation = if fixed {
            columns && !matches!(line.as_bytes()[5], b' ' | b'0')
        } else {
            continued
        };
        let code = if columns {
            line.get(6..72).unwrap_or(&line[6..])
        } else {
            line
        };
        if code.trim().is_empty()
            || (code.trim_start().starts_with('!') && !(fixed && continuation && quote.is_some()))
        {
            continue;
        }
        if !continuation {
            quote = None;
        }
        let masked = mask_literals(code, &mut quote);
        let code = masked.trim();
        if !continuation {
            flush(&mut statement, start, last, src);
            start = i + 1;
        } else if statement.is_empty() {
            start = i + 1;
        }
        last = i + 1;
        continued = !fixed && code.ends_with('&');
        let code = code.trim_start_matches('&').trim_end_matches('&');
        if fixed && continuation && !statement.is_empty() && !code.is_empty() {
            // A fixed-form continuation can divide a token, including a
            // keyword or a procedure name. Keep a separator after complete
            // statement keywords that introduce an operand or declaration.
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            if !statement.ends_with(word)
                || !code.starts_with(word)
                || re!(
                    r"(?ix)^\s*(?:(?:pure|impure|elemental|recursive|module|integer|real|
                    double|precision|logical|character|complex|abstract|block|end)\s+)*
                    (?:call|program|module|subroutine|function|procedure|use|type|interface|
                    block|data|end|integer|real|complex|logical|character|double|precision|
                    recursive|pure|impure|elemental|external|dimension|abstract)$"
                )
                .is_match(statement.rsplit([';', ')']).next().unwrap_or_default())
            {
                statement.push(' ');
            }
        }
        statement.push_str(code);
    }
    flush(&mut statement, start, last, src);
    if let Some(&open) = src.stack.last() {
        src.error.get_or_insert(src.entities[open].start_line);
    } else if start != 0 && src.entities.is_empty() {
        src.error.get_or_insert(start);
    }
}

// A literal may span physical lines. Keep its delimiter until the
// matching quote, and keep a free-form continuation marker visible.
fn mask_literals(code: &str, quote: &mut Option<char>) -> String {
    let mut masked = String::with_capacity(code.len());
    let mut chars = code.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(delimiter) = *quote {
            if ch == delimiter && chars.next_if_eq(&ch).is_none() {
                *quote = None;
                masked.push(' ');
            }
        } else if ch == '!' {
            break;
        } else if matches!(ch, '\'' | '"') {
            *quote = Some(ch);
            masked.push(' ');
        } else {
            masked.push(ch);
        }
    }
    if quote.is_some() && code.trim_end().ends_with('&') {
        masked.push('&');
    }
    masked
}

// Consume one type selector, including nested calls such as kind(1.0d0).
fn after_selector(rest: &str) -> &str {
    let text = rest.trim_start();
    // Legacy CHARACTER*(expr) uses the same balanced selector.
    let text = text
        .strip_prefix('*')
        .map(str::trim_start)
        .filter(|s| s.starts_with('('))
        .unwrap_or(text);
    if text.starts_with('(') {
        let mut depth = 0usize;
        for (i, byte) in text.bytes().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &text[i + 1..];
                    }
                }
                _ => {}
            }
        }
    } else if let Some(length) = re!(r"^\*\s*\d+").find(text) {
        return &text[length.end()..];
    }
    rest
}

fn parse_statement(
    text: &str,
    line: usize,
    end: usize,
    src: &mut Source,
    executing: &mut HashSet<usize>,
) {
    let text = re!(r"^\d+\s+").replace(text, "");
    let text = text.as_ref();
    if let Some(c) = name_re!(r"(?i)^end\s*block(?:\s+(@name))?$").captures(text) {
        let name = c.get(1).map_or("", |m| m.as_str());
        // END BLOCK DATA can also terminate a program unit.
        if !name.eq_ignore_ascii_case("data") || !src.blocks.is_empty() {
            if src.scope().is_some_and(|s| s.block.is_some()) {
                let Some((_, opening)) = src.blocks.pop() else {
                    src.error.get_or_insert(line);
                    return;
                };
                if !name.eq_ignore_ascii_case(&opening) {
                    src.error.get_or_insert(line);
                }
            } else {
                src.error.get_or_insert(line);
            }
            return;
        }
    }
    let ending = name_re!(
        r"(?i)^end\s*(?:(program|module|submodule|procedure|subroutine|function|type|interface)|(block\s*data))?(?:\s+@name(?:\s*\([^)]*\))?)?$"
    );
    if let Some(c) = ending.captures(text) {
        let kind = c
            .get(1)
            .map(|m| m.as_str())
            .or_else(|| c.get(2).map(|_| "block_data"));
        if kind.is_none() && !text.eq_ignore_ascii_case("end") {
            return; // END IF, END DO...
        }
        if src.stack.is_empty()
            && (text.eq_ignore_ascii_case("end") || text.eq_ignore_ascii_case("end program"))
        {
            src.open("program", "anonymous", "program", line);
        }
        if let Some(&open) = src.stack.last() {
            if kind.is_some_and(|k| !k.eq_ignore_ascii_case(&src.entities[open].kind)) {
                src.error.get_or_insert(line);
            }
            src.close_to(src.stack.len() - 1, end);
        }
        return;
    }
    let module_scope = src
        .stack
        .last()
        .is_some_and(|&i| matches!(src.entities[i].kind.as_str(), "module" | "submodule"));
    let submodule =
        name_re!(r"(?i)^submodule\s*\(\s*(@name(?:\s*:\s*@name)?)\s*\)\s*(@name)$").captures(text);
    // Construct names may themselves spell keywords such as INTERFACE.
    let block = name_re!(r"(?i)^(?:(@name)\s*:\s*)?block$").captures(text);
    let decl = match &submodule {
        Some(c) => Some(("submodule", &c[2])),
        None if block.is_some() => None,
        None => declaration(text, module_scope),
    };
    // The PROGRAM statement is optional. A specification or executable
    // statement outside any unit begins an unnamed main program.
    if src.stack.is_empty() && matches!(decl, None | Some(("type" | "interface", _))) {
        src.open("program", "anonymous", "program", line);
    }
    if let Some((kind, name)) = decl {
        // Bound nested name growth and repeated body hashing on malformed input.
        if src.stack.len() >= 16 {
            src.error.get_or_insert(line);
            return;
        }
        if kind == "type" && module_scope {
            if let Some((attrs, _)) = text.split_once("::") {
                for attr in declaration_fields(attrs).map(str::trim) {
                    let public = attr.eq_ignore_ascii_case("public");
                    if public || attr.eq_ignore_ascii_case("private") {
                        let Some(&owner) = src.stack.last() else {
                            src.error.get_or_insert(line);
                            return;
                        };
                        src.refs
                            .access
                            .entry(owner)
                            .or_default()
                            .public_names
                            .insert(name.to_ascii_lowercase(), public);
                    }
                }
            }
        }
        if let Some(c) = &submodule {
            let host = c[1]
                .split_whitespace()
                .collect::<String>()
                .to_ascii_lowercase();
            src.refs.hosts.insert(src.entities.len(), host);
        }
        // An EXTERNAL dummy receives its target from the caller. Its
        // local spelling cannot identify a file-level implementation.
        if matches!(kind, "function" | "subroutine") {
            if let Some(args) =
                name_re!(r"(?i)\b(?:function|subroutine)\s+@name\s*\(([^)]*)\)").captures(text)
            {
                let scope = &mut src
                    .refs
                    .names
                    .entry(Scope::unit(src.entities.len()))
                    .or_default()
                    .bindings;
                for arg in args[1].split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    scope.insert(arg.to_ascii_lowercase(), Binding::Dummy);
                }
            }
        }
        if kind == "interface" && name.contains('(') {
            // A dot in operator(.plus.) would split the qualified name.
            // Keep the original spelling in the signature.
            let mut generic = name.to_ascii_lowercase();
            generic.retain(|c| !c.is_whitespace() && c != '.');
            src.open(kind, &generic, text, line);
        } else {
            src.open(kind, name, text, line);
        }
        if kind == "function" {
            // The result length can itself be a specification expression.
            let header = text.to_ascii_lowercase();
            if let Some(prefix) = re!(r"\bcharacter\s*(?:\*\s*)?\(").find(&header) {
                selector_calls(&header[prefix.end() - 1..], line, src);
            }
        }
        return;
    }
    let Some(scope) = src.scope() else {
        return;
    };
    if let Some(c) = block {
        executing.insert(scope.symbol);
        let block = Some(src.refs.block_parents.len());
        src.refs.block_parents.push(scope);
        src.blocks.push((
            Scope { block, ..scope },
            c.get(1).map_or("", |m| m.as_str()).into(),
        ));
        return;
    }
    let owner = scope.symbol;
    let lower = text.to_ascii_lowercase();
    if !executing.contains(&owner)
        && matches!(
            src.entities[owner].kind.as_str(),
            "program" | "subroutine" | "function" | "procedure"
        )
        && statement_function(&lower, line, scope, src)
    {
        return;
    }
    if src.entities[owner].kind == "module" {
        if let Some(access) = re!(r"^(public|private)\b\s*(?:::\s*)?(.*)$").captures(&lower) {
            let public = &access[1] == "public";
            let rule = src.refs.access.entry(owner).or_default();
            if access[2].is_empty() {
                rule.private = !public;
            } else {
                for name in access[2].split(',') {
                    rule.public_names.insert(name.trim().into(), public);
                }
            }
            return;
        }
    }
    let use_stmt = name_re!(
        r"^use\b\s*(?:,\s*(non_intrinsic|intrinsic)\s*)?(?:::\s*)?(@name)\s*(?:,\s*(only\s*:)?(.*))?$"
    );
    if let Some(c) = use_stmt.captures(&lower) {
        if c.get(1).is_some_and(|m| m.as_str() == "intrinsic") {
            return;
        }
        let names = c
            .get(4)
            .map_or("", |m| m.as_str())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let (local, remote) = s.split_once("=>").unwrap_or((s, s));
                (local.trim().into(), remote.trim().into())
            })
            .collect();
        src.refs
            .names
            .entry(scope)
            .or_default()
            .uses
            .push(src.refs.uses.len());
        src.refs.uses.push(Use {
            line,
            module: c[2].into(),
            only: c.get(3).is_some(),
            names,
        });
        return;
    }
    // A procedure pointer has a runtime target. Its local name must
    // shadow an unrelated external even after pointer assignment.
    if let Some(rest) = lower
        .strip_prefix("procedure")
        .filter(|s| s.trim_start().starts_with('('))
    {
        if let Some((attrs, names)) = after_selector(rest).split_once("::") {
            let mut visibility = None;
            let mut pointer = false;
            for attr in declaration_fields(attrs) {
                match attr.trim() {
                    "pointer" => pointer = true,
                    "public" => visibility = Some(true),
                    "private" => visibility = Some(false),
                    _ => {}
                }
            }
            if pointer {
                declare_objects(
                    names,
                    line,
                    scope,
                    Some(Binding::ProcedurePointer),
                    visibility,
                    src,
                );
                return;
            }
        }
    }
    if let Some(c) =
        name_re!(r"^(intrinsic|external)(?:\s*::\s*|\s+)(@name(?:\s*,\s*@name)*)$").captures(&lower)
    {
        let binding = if &c[1] == "intrinsic" {
            Binding::Intrinsic
        } else {
            Binding::External
        };
        let scope = &mut src.refs.names.entry(scope).or_default().bindings;
        for name in c[2].split(',') {
            scope.entry(name.trim().into()).or_insert(binding);
        }
        return;
    }
    if re!(r"^common(?:\s+[a-z]|\s*/)").is_match(&lower) {
        // COMMON may start with unnamed objects and contain several
        // /block/ groups, with or without a comma between groups.
        for objects in split_top_level(&lower["common".len()..], '/').step_by(2) {
            declare_objects(objects, line, scope, None, None, src);
        }
        return;
    }
    // A standalone attribute can supply the array shape separately
    // from the type. Only shaped objects bind an array, and calls in
    // their bounds still need resolution. Require a declarator here so
    // assignments such as "target = values(1)" remain executable.
    if let Some(c) =
        name_re!(r"^(?:allocatable|pointer|target)(?:\s*::\s*|\s+)(@name.*)$").captures(&lower)
    {
        declare_objects(&c[1], line, scope, None, None, src);
        return;
    }
    // An array reference has the same spelling as a function call.
    let data_decl = re!(
        r"^(?:integer|logical|real|double\s+precision|complex|character|dimension|type|class)\b"
    );
    if let Some(decl) = data_decl.find(&lower) {
        // A kind/length selector can contain '='. Only inspect the
        // declarator names, outside all selectors and initializers.
        let rest = &lower[decl.end()..];
        let tail = after_selector(rest);
        // Keywords may also be variable names. An assignment or component
        // selection after the name or subscripts makes this an expression.
        if tail.trim_start().starts_with(['=', '%']) {
            executing.insert(owner);
            expression_calls(rest, line, src);
            return;
        }
        let selector = &rest[..rest.len() - tail.len()];
        if matches!(decl.as_str(), "type" | "class") {
            // TYPE(t(expr)) names the type t, not a call to t.
            if let Some(prefix) = name_re!(r"^\s*\(\s*@name").find(selector) {
                expression_calls(&selector[prefix.end()..], line, src);
            }
        } else {
            expression_calls(selector, line, src);
        }
        let (attr, vars) = tail.split_once("::").unwrap_or(("", tail));
        let mut binding = (decl.as_str() == "dimension").then_some(Binding::Array);
        let mut visibility = None;
        for field in declaration_fields(attr) {
            match field.trim() {
                "public" => visibility = Some(true),
                "private" => visibility = Some(false),
                "intrinsic" => binding = Some(Binding::Intrinsic),
                "external" => binding = Some(Binding::External),
                item if re!(r"^dimension\b").is_match(item) => {
                    binding = Some(Binding::Array);
                    expression_calls(&item["dimension".len()..], line, src);
                }
                item if re!(r"^codimension\b").is_match(item) => {
                    expression_calls(&item["codimension".len()..], line, src);
                }
                _ => {}
            }
        }
        declare_objects(vars, line, scope, binding, visibility, src);
        return;
    }
    // Specification statements without a binding handler above can precede
    // a statement function. Executable statements end that part of this unit.
    if !re!(
        r"(?x)^(?:implicit|parameter|intent|optional|save|equivalence|namelist|data|
        procedure|include|bind|value|asynchronous|codimension|contiguous|volatile|format|entry)
        \b\s*(?:$|[^=%\s])"
    )
    .is_match(&lower)
    {
        executing.insert(owner);
    }
    statement_calls(&lower, line, src);
}

// A statement function's dummy arguments are bare names. A known array,
// dummy or explicitly imported name on the left instead denotes an assignment.
fn statement_function(text: &str, line: usize, scope: Scope, src: &mut Source) -> bool {
    let Some((head, rhs)) = text.split_once('=') else {
        return false;
    };
    if rhs.starts_with(['=', '>']) {
        return false;
    }
    let Some(c) = name_re!(r"^(@name)\s*\(\s*(?:@name(?:\s*,\s*@name)*)?\s*\)\s*$").captures(head)
    else {
        return false;
    };
    let names = src.refs.names.entry(scope).or_default();
    let name = &c[1];
    if names.bindings.contains_key(name)
        || names
            .uses
            .iter()
            .any(|&i| src.refs.uses[i].names.contains_key(name))
    {
        return false;
    }
    names
        .bindings
        .insert(name.into(), Binding::StatementFunction);
    expression_calls(rhs, line, src);
    true
}

fn declare_objects(
    vars: &str,
    line: usize,
    scope: Scope,
    binding: Option<Binding>,
    visibility: Option<bool>,
    src: &mut Source,
) {
    for field in declaration_fields(vars) {
        if let Some(name) = name_re!(r"^\s*(@name)\s*(\()?").captures(field) {
            if let Some(binding) = binding.or(name.get(2).map(|_| Binding::Array)) {
                src.refs
                    .names
                    .entry(scope)
                    .or_default()
                    .bindings
                    .entry(name[1].into())
                    .or_insert(binding);
            }
            // Scan bounds, lengths and initializers, excluding the
            // declared name itself (work(width()) only calls width).
            if let Some(identifier) = name.get(1) {
                expression_calls(&field[identifier.end()..], line, src);
            }
            if let Some(public) = visibility {
                src.refs
                    .access
                    .entry(scope.symbol)
                    .or_default()
                    .public_names
                    .insert(name[1].into(), public);
            }
        }
    }
}

fn selector_calls<'a>(rest: &'a str, line: usize, src: &mut Source) -> &'a str {
    let tail = after_selector(rest);
    expression_calls(&rest[..rest.len() - tail.len()], line, src);
    tail
}

fn statement_calls(text: &str, line: usize, src: &mut Source) {
    // A named construct or a logical IF can precede the action statement.
    let mut text = name_re!(r"^@name\s*:\s*")
        .find(text)
        .map_or(text, |m| &text[m.end()..]);
    if let Some(prefix) = re!(r"^if\s*\(").find(text) {
        text = selector_calls(&text[prefix.end() - 1..], line, src).trim_start();
    }
    if let Some(c) = name_re!(r"^call\s+(@name)").captures(text) {
        let Some(name) = c.get(1) else {return;};
        text = &text[name.end()..];
        if !text.trim_start().starts_with('%') {
            src.call("subroutine", name.as_str(), line);
        }
    } else if let Some(prefix) = re!(
        r"^(?:write|read|print|open|close|inquire|wait|rewind|flush|backspace|end\s*file|format|allocate|deallocate|nullify|associate|where|else\s*where|else\s*if|forall|do\s*(?:\d+\s+)?(?:while|concurrent)|select\s*(?:case|type|rank)|case|rank|sync\s*(?:images|all|memory|team)|event\s*(?:post|wait)|(?:form|change)\s*team|lock|unlock|critical)\s*\("
    ).find(text) {
        // Only the statement head is special. A control list or output
        // item can contain a real function named READ, WRITE, etc.
        text = &text[prefix.end() - 1..];
    }
    expression_calls(text, line, src);
}

fn expression_calls(text: &str, line: usize, src: &mut Source) {
    if !text.contains('(') {
        return;
    }
    let sections = section_selectors(text);
    for c in name_re!(r"\b(@name)\s*(\()").captures_iter(text) {
        let Some(c_group2) = c.get(2) else {
            continue;
        };
        let Some(name) = c.get(1) else {
            continue;
        };
        if sections.contains(&c_group2.start()) || text[..name.start()].trim_end().ends_with('%') {
            continue;
        }
        src.call("function", name.as_str(), line);
    }
}

// Commas inside dimensions and array constructors do not split the declaration.
fn declaration_fields(text: &str) -> impl Iterator<Item = &str> {
    split_top_level(text, ',')
}

fn split_top_level(text: &str, separator: char) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    text.split(move |c| {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == separator && depth == 0
    })
}

// A colon in a subscript list denotes a substring or an array section.
// Only mark its immediate delimiter so f(s(1:2)) and f([integer :: 1])
// still resolve f. Literals and comments have already been masked.
fn section_selectors(text: &str) -> std::collections::HashSet<usize> {
    let mut sections = std::collections::HashSet::new();
    if text.contains(':') {
        let mut opens = Vec::new();
        for (i, byte) in text.bytes().enumerate() {
            match byte {
                b'(' | b'[' => opens.push(i),
                b')' | b']' => {
                    opens.pop();
                }
                b':' => {
                    if let Some(&open) = opens.last() {
                        sections.insert(open);
                    }
                }
                _ => {}
            }
        }
    }
    sections
}

fn declaration(text: &str, module_scope: bool) -> Option<(&'static str, &str)> {
    if let Some(c) = name_re!(r"(?i)^block\s*data(?:\s+(@name))?$").captures(text) {
        return Some(("block_data", c.get(1).map_or("anonymous", |m| m.as_str())));
    }
    // Inside an interface MODULE PROCEDURE names a specific binding.
    // Only a module or submodule can contain a separate procedure body.
    if module_scope {
        if let Some(c) = name_re!(r"(?i)^module\s+procedure\s+(@name)$").captures(text) {
            return Some(("procedure", c.get(1)?.as_str()));
        }
    }
    let prefix = re!(
        r"(?i)^(?:pure|impure|recursive|non_recursive|elemental|module|integer|logical|real|double\s+precision|complex|character|type|class)\b"
    );
    let mut rest = text;
    while let Some(m) = prefix.find(rest) {
        rest = after_selector(&rest[m.end()..]).trim_start();
    }
    if let Some(c) = name_re!(r"(?i)^(subroutine|function)\s+(@name)").captures(rest) {
        let kind = if c[1].eq_ignore_ascii_case("function") {
            "function"
        } else {
            "subroutine"
        };
        return Some((kind, c.get(2)?.as_str()));
    }
    if let Some(c) = name_re!(r"(?i)^(program|module)\s+(@name)\s*$").captures(text) {
        let kind = if c[1].eq_ignore_ascii_case("program") {
            "program"
        } else {
            "module"
        };
        return Some((kind, c.get(2)?.as_str()));
    }
    if let Some(c) = name_re!(r"(?i)^type\b\s*(?:,[^:]+)?(?:::\s*)?(@name)\b").captures(text) {
        if !c[1].eq_ignore_ascii_case("is") {
            return Some(("type", c.get(1)?.as_str()));
        }
    }
    if let Some(c) = re!(r"(?i)^(?:abstract\s+)?interface(?:\s+(.+))?$").captures(text) {
        return Some(("interface", c.get(1).map_or("anonymous", |m| m.as_str())));
    }
    None
}

#[test]
fn gnu_leading_underscores_preserve_procedure_identity() {
    let mut src = Source::default();
    scan(
        "runtime.f90",
        &[
            "function _kind_impl(x)",
            "  integer :: x, _kind_impl",
            "  _kind_impl = x",
            "end function _kind_impl",
            "function _kind(x)",
            "  integer :: x, _kind",
            "  _kind = _KIND_IMPL(x)",
            "end function _kind",
        ],
        &mut src,
    );
    assert_eq!(src.error, None);
    assert_eq!(src.entities.len(), 2);
    assert_eq!(src.entities[0].name, "_kind_impl");
    assert_eq!(src.entities[1].name, "_kind");
    assert_eq!(src.refs.calls.len(), 1);
    assert_eq!(src.refs.calls[0].name, "_kind_impl");
    assert_eq!(src.refs.calls[0].scope.symbol, 1);
}
