//! Match an F# member application only when syntax identifies its owner.
//! Keep methods out of the unqualified, name-only lookup path.
use super::*;

fn unique_type<'a>(index: &ByName<'a>, name: &str) -> Option<&'a Symbol> {
    let mut candidates = index
        .get(name)?
        .iter()
        .copied()
        .filter(|s| s.language == "F#" && s.kind == "type");
    let ty = candidates.next()?;
    candidates.next().is_none().then_some(ty)
}

fn self_receiver(from: &Symbol, qualifier: &str, before: &str) -> bool {
    if from.kind != "method" || from.container_id.is_empty() {
        return false;
    }
    let Some((header, body)) = before.split_once('=') else {
        return false;
    };
    let Some(m) = re!(r"\b(?:override|member)\s+(?:(?:internal|private|public)\s+)?([a-z][\w']*)\.([A-Za-z_][\w']*)").captures(header) else {return false;};
    // A pattern, lambda or another binding could rebind the self name.
    &m[1] == qualifier
        && &m[2] == short_name(from)
        && !body
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '\'')
            .any(|s| s == qualifier)
}

impl Project<'_> {
    pub(super) fn member_scope(
        &self,
        from: &Symbol,
        name: &str,
        qualifier: &str,
        before: &str,
        after: &str,
        file_header: &[&str],
    ) -> Option<Scope> {
        let methods = self.global.get(name)?;
        if !methods
            .iter()
            .any(|s| s.kind == "method" && s.language == "F#")
        {
            return None;
        }
        let invoke = after.trim_start_matches([' ', '\t']).starts_with('(');
        let static_receiver = qualifier.starts_with(char::is_uppercase);
        let owner = if static_receiver {
            let ty = unique_type(&self.global, qualifier)?;
            // Static methods can serve as functions in a pipeline. A plain
            // qualified reference by itself supplies no call evidence.
            let mapped =
                before.trim_end().ends_with("|> Seq.map") && after.trim_start().starts_with("|>");
            if !(invoke || mapped)
                || ty.file_path != from.file_path
                || ty.start_line >= from.start_line
                || before
                    .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '\'')
                    .any(|s| s == qualifier)
            {
                return None;
            }
            ty.id.as_str()
        } else if invoke && self_receiver(from, qualifier, before) {
            from.container_id.as_str()
        } else {
            // Immediately adjacent, immutable constructor binding. Demand an
            // open of the containing module for a cross-file receiver.
            if !(invoke || application::argument(before, after)) {
                return None;
            }
            let binding =
                re!(r"\blet\s+([a-z][\w']*)\s*=\s*([A-Z][\w']*)\(\)\s*\n\s*(?:match\s+)?$")
                    .captures(before)?;
            if &binding[1] != qualifier {
                return None;
            }
            let ty = unique_type(&self.global, &binding[2])?;
            if ty.file_path != from.file_path {
                let module = self.scopes.get(ty.id.as_str())?;
                let short = module.rsplit('.').next()?;
                if !file_header.iter().any(|line| {
                    line.trim()
                        .strip_prefix("open ")
                        .is_some_and(|path| path == module || path == short)
                }) {
                    return None;
                }
            }
            ty.id.as_str()
        };
        let mut matching = methods
            .iter()
            .copied()
            .filter(|s| s.kind == "method" && s.container_id == owner);
        let target = matching.next()?;
        if matching.next().is_some()
            || target.id == from.id
            || target.signature.starts_with("static member ") != static_receiver
        {
            return None;
        }
        Some(Scope::Member(target.id.clone()))
    }
}

#[test]
fn fsharp_member_receiver_is_not_a_shadow_or_overload() {
    let from = Symbol {
        name: "Render".into(),
        kind: "method".into(),
        container_id: "A".into(),
        ..Default::default()
    };
    assert!(self_receiver(
        &from,
        "x",
        "override x.Render() =\n let sb = Builder()\n "
    ));
    assert!(!self_receiver(
        &from,
        "x",
        "override x.Render() =\n let x = Other()\n "
    ));
    let member = Symbol {
        name: "Write".into(),
        kind: "method".into(),
        language: "F#".into(),
        container_id: "A".into(),
        id: "A.Write".into(),
        ..Default::default()
    };
    let mut project = Project::default();
    project.global.insert("Write", vec![&member]);
    let check = |p: &Project| {
        p.member_scope(&from, "Write", "x", "override x.Render() = ", "(1)", &[])
            .is_some()
    };
    assert!(check(&project));
    project.global.get_mut("Write").expect("name").push(&member);
    assert!(!check(&project));
}
