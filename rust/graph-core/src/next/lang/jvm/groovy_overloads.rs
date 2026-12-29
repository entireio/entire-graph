//! Only ordinary fixed signatures on the caller's own statically compiled
//! class. Unknown conversions, default arguments or competing signatures
//! leave the entire name group to the existing resolver.
use super::{masked, without_annotations};
use crate::model::{File, Symbol};

fn ident(word: &str) -> bool {
    word.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$'))
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
}

fn parameters(signature: &str) -> Option<Vec<&str>> {
    let (_, tail) = signature.split_once('(')?;
    let (args, _) = tail.split_once(')')?;
    if args.trim().is_empty() {
        return Some(vec![]);
    }
    args.split(',')
        .map(|p| {
            let mut words = p.split_whitespace();
            let ty = words.next()?;
            let name = words.next()?;
            (ident(ty.strip_suffix("[]").unwrap_or(ty)) && ident(name) && words.next().is_none())
                .then_some(ty)
        })
        .collect()
}

fn explicit_type(arg: &str) -> Option<&str> {
    let (ty, value) = arg.strip_prefix('(')?.split_once(')')?;
    let ty = ty.trim().strip_suffix("<?>").unwrap_or(ty.trim());
    (ident(value.trim()) && ident(ty.strip_suffix("[]").unwrap_or(ty))).then_some(ty)
}

// A complete argument must be a plain variable, an explicit cast of a
// variable or a call of Object.toString(). Never count commas in a nested
// expression as distinct arguments.
fn arguments(rest: &str) -> Option<Vec<&str>> {
    let args = rest.trim_start().strip_prefix('(')?;
    let mut depth = 0;
    for (i, b) in args.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' if depth == 0 => {
                let args = args[..i].trim();
                if args.is_empty() {
                    return Some(Vec::new());
                }
                return args
                    .split(',')
                    .map(|arg| {
                        let arg = arg.trim();
                        (ident(arg)
                            || explicit_type(arg).is_some()
                            || arg.strip_suffix(".bytes").is_some_and(ident)
                            || arg.strip_suffix(".toString()").is_some_and(ident))
                        .then_some(arg)
                    })
                    .collect();
            }
            b')' => depth -= 1,
            _ => {}
        }
    }
    None
}

// Groovy exposes the byte[] getBytes() extension for java.io.File as
// a property. Restrict this inference to a parameter of the enclosing
// method and its first statement, before reassignment or closure capture.
fn file_bytes(src: &str, head: &str, before: &str, receiver: &str) -> bool {
    if !matches!(before.trim(), "" | "return") {
        return false;
    }
    let Some((_, args)) = head.split_once('(') else {
        return false;
    };
    let Some((params, _)) = args.split_once(')') else {
        return false;
    };
    params.split(',').any(|p| {
        let mut words = p.split_whitespace();
        matches!(words.next(), Some("File" | "java.io.File"))
            && words.next() == Some(receiver)
            && words.next().is_none()
    }) && !src.lines().any(|line| {
        let line = line.trim();
        let path = line.trim_end_matches(';');
        line.starts_with("import ")
            && (path.ends_with(".File") && path != "import java.io.File"
                || path.ends_with(" as File")
                || path.ends_with(".*"))
            || line.contains("class File ")
            || line.contains("class File{")
    })
}

pub(crate) fn fixed_calls<'a>(
    file: &File,
    from: &Symbol,
    name: &str,
    block: &str,
    candidates: &[&'a Symbol],
) -> Option<Vec<(&'a Symbol, usize)>> {
    if from.kind != "method"
        || from.local
        || from.container_id.is_empty()
        || !ident(name)
        || candidates
            .iter()
            .any(|c| c.kind != "method" || c.container_id != from.container_id || c.local)
    {
        return None;
    }
    let owner = file.symbols.iter().find(|s| s.id == *from.container_id)?;
    let src = std::str::from_utf8(&file.content).ok()?;
    if owner.kind != "class"
        || owner.name == name
        || !src
            .lines()
            .nth(owner.start_line.checked_sub(2)?)
            .is_some_and(|l| {
                matches!(
                    l.trim(),
                    "@CompileStatic" | "@groovy.transform.CompileStatic"
                )
            })
        || block.contains("@CompileDynamic")
        || src
            .lines()
            .nth(from.start_line.checked_sub(2)?)
            .is_some_and(|l| l.trim_start().starts_with('@'))
    {
        return None;
    }
    let signatures = candidates
        .iter()
        .map(|c| without_annotations(&c.signature))
        .collect::<Option<Vec<_>>>()?;
    let formals = signatures
        .iter()
        .map(|s| parameters(s))
        .collect::<Option<Vec<_>>>()?;
    let code = String::from_utf8(masked(block.as_bytes())).ok()?;
    let (head, body) = code.split_once('{')?;
    if head
        .split_once('(')?
        .1
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
        .any(|w| w == name)
    {
        return None;
    }
    let mut selected = vec![];
    for (at, _) in body.match_indices(name) {
        let before = &body[..at];
        let after = &body[at + name.len()..];
        let word = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$');
        if before.as_bytes().last().is_some_and(word) || after.as_bytes().first().is_some_and(word)
        {
            continue;
        }
        if before.trim_end().ends_with(['.', ':', '&']) || before.trim_end().ends_with("new") {
            return None;
        }
        // Masking prevents finding calls in comments and strings. Parse
        // actual arguments from source: a string isn't an empty argument list.
        let offset = head.len() + 1 + at;
        let args = arguments(block.get(offset + name.len()..)?)?;
        let mut available: Vec<_> = formals
            .iter()
            .enumerate()
            .filter(|(_, p)| p.len() == args.len())
            .collect();
        for (i, arg) in args.iter().enumerate() {
            if let Some(ty) = explicit_type(arg) {
                available.retain(|(_, p)| p[i] == ty);
            } else if let Some(receiver) = arg.strip_suffix(".bytes") {
                if !file_bytes(src, head, before, receiver) {
                    return None;
                }
                available.retain(|(_, p)| p[i] == "byte[]");
            } else if arg.ends_with(".toString()") {
                let target = if available.iter().any(|(_, p)| p[i] == "String") {
                    "String"
                } else {
                    "CharSequence"
                };
                available.retain(|(_, p)| p[i] == target);
            }
        }
        let [(index, _)] = available.as_slice() else {
            return None;
        };
        let to = candidates[*index];
        if to.id == from.id {
            return None;
        }
        selected.push((to, offset));
    }
    (!selected.is_empty()).then_some(selected)
}

#[test]
fn groovy_fixed_overloads_use_annotated_formals_and_casts() {
    let single = "void save(String name)";
    let annotated = "void save(String name, @A(value = X, tag = 'a)b') @B(X) Closure spec)";
    for (first, second) in [(single, annotated), (annotated, single)] {
        let src = format!(
            r#"@CompileStatic
class Directory {{
    {first} {{ }}
    {second} {{ }}
    void set(File data) {{ }}
    void set(byte[] data) {{ }}
    void pick() {{ }}
    void pick(int count) {{ }}
    void use(Object data) {{
        set((File) data)
        set((byte[]) data)
    }}
    def "a test"() {{ }}
}}"#
        );
        let mut file = File {
            id: "file:Directory.groovy".into(),
            path: "Directory.groovy".into(),
            language: "Groovy".into(),
            content: src.into_bytes(),
            ..Default::default()
        };
        let parsed = super::parse(&file.path, &file.content);
        file.symbols = crate::symbols::records("test", &file, parsed.entities);
        let owner = file
            .symbols
            .iter()
            .find(|s| s.kind == "class")
            .expect("class")
            .id
            .clone();
        for method in file.symbols.iter_mut().filter(|s| s.kind == "method") {
            method.container_id = owner.clone().into();
        }
        let method = |sig: &str| {
            file.symbols
                .iter()
                .find(|s| s.signature == sig)
                .expect("method")
        };
        let group = |name: &str| {
            file.symbols
                .iter()
                .filter(|s| s.name == name)
                .collect::<Vec<_>>()
        };
        assert_eq!(group("a test").len(), 1);
        let use_data = method("void use(Object data)");
        let body = "void use(Object data) { set((File) data); set((byte[]) data) }";
        let targets = fixed_calls(&file, use_data, "set", body, &group("set")).expect("both sites");
        assert_eq!(targets.len(), 2);
        for ((target, at), expected) in targets
            .into_iter()
            .zip(["void set(File data)", "void set(byte[] data)"])
        {
            assert_eq!(target.signature, expected);
            assert!(body[at..].starts_with("set("));
        }
        let body = "void use(File data) { set(data.bytes) }";
        let targets = fixed_calls(&file, use_data, "set", body, &group("set")).expect("File.bytes");
        assert_eq!(targets[0].0.signature, "void set(byte[] data)");
        let body = format!("{annotated} {{ save(name) }}");
        let targets =
            fixed_calls(&file, method(annotated), "save", &body, &group("save")).expect("sibling");
        assert_eq!(targets[0].0.signature, single);
        for (name, body) in [
            ("set", "void use(Object data) { set(data) }"),
            ("set", "void use(Object data) { set(data.bytes) }"),
            ("set", "void use(File data) { set(other.bytes) }"),
            ("set", "void use(File data) { run { set(data.bytes) } }"),
            ("set", "void use(Object data) { other.set((File) data) }"),
            ("pick", "void use(Object data) { pick('x') }"),
            ("pick", "void use(Closure pick) { pick(data) }"),
            ("pick", "void use(Object data) { /* pick(data) */ }"),
        ] {
            assert!(
                fixed_calls(&file, use_data, name, body, &group(name)).is_none(),
                "{body}"
            );
        }
        file.content[1] = b'Z';
        let caller = file
            .symbols
            .iter()
            .find(|s| s.name == "use")
            .expect("caller");
        let candidates = file
            .symbols
            .iter()
            .filter(|s| s.name == "save")
            .collect::<Vec<_>>();
        assert!(fixed_calls(
            &file,
            caller,
            "save",
            "void use(Object data) {save(data)}",
            &candidates
        )
        .is_none());
    }
}
