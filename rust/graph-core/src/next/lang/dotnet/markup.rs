use super::*;
use quick_xml::{events::Event, name::ResolveResult, NsReader, XmlVersion};

pub(super) fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map_or("", |p| p.1)
        .to_ascii_lowercase()
}

pub(super) fn solution(path: &str) -> bool {
    matches!(extension(path).as_str(), "sln" | "slnx")
}

// ProjectReference Include is a list of MSBuild item specs. Only these two
// reserved properties have a known value without evaluating build inputs.
// Both are relative to this project for items in its own file.
fn project_item(item: &str) -> &str {
    let Some((property, tail)) = item.split_once(')') else {
        return item;
    };
    if property.eq_ignore_ascii_case("$(MSBuildProjectDirectory") {
        return tail.strip_prefix(['/', '\\']).unwrap_or(item);
    }
    if property.eq_ignore_ascii_case("$(MSBuildThisFileDirectory") {
        return tail.strip_prefix(['/', '\\']).unwrap_or(tail);
    }
    item
}

fn project_path(path: &str, reference: &str) -> Option<String> {
    let reference = reference.replace('\\', "/");
    if reference.starts_with('/') || reference.contains([':', '$', '*', '?']) {
        return None;
    }
    let mut parts: Vec<_> = path.split('/').collect();
    parts.pop();
    for part in reference.split('/') {
        match part {
            "." | "" => (),
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/").to_lowercase())
}

#[derive(Default)]
pub(crate) struct Markup {
    pub(super) root_namespace: String,
    pub class: Option<String>,
    pub usings: Vec<String>,
    pub aliases: Vec<String>,
    pub unknown_imports: bool,
    types: Vec<(usize, String)>,
    handlers: Vec<(usize, String)>,
    projects: Vec<(usize, String)>,
}

/// A XAML code-behind type or project-wide static imports, read by the
/// same literal-only scanner used for .NET declarations.
pub(crate) fn csharp_inputs(path: &str, bytes: &[u8], xaml: bool) -> Option<Markup> {
    scan(path, std::str::from_utf8(bytes).ok()?, xaml).ok()
}

// Read literal attributes only. Do not expand DTD entities, build properties,
// resource references, or markup extensions.
pub(super) fn scan(path: &str, text: &str, xaml: bool) -> Result<Markup, String> {
    let mut out = Markup::default();
    let text = text.trim_start_matches('\u{feff}');
    let ext = extension(path);
    if ext == "sln" {
        let mut valid = false;
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.starts_with("Microsoft Visual Studio Solution File") {
                valid = true;
            }
            if line.starts_with("Project(") {
                let cap = re!(r#"^Project\("[^"]+"\)\s*=\s*"[^"]*"\s*,\s*"([^"]+)""#)
                    .captures(line)
                    .ok_or_else(|| format!("invalid solution entry on line {}", i + 1))?;
                valid = true;
                out.projects.push((i + 1, cap[1].into()));
            }
        }
        return valid
            .then_some(out)
            .ok_or_else(|| "invalid Visual Studio solution".into());
    }
    let mut xml = NsReader::from_str(text);
    let mut depth = 0usize;
    let mut root = false;
    let mut property_group = false;
    let mut ambiguous_root = false;
    let mut sdk_project = false;
    let mut line = 1;
    let mut offset = 0;
    loop {
        let before = usize::try_from(xml.buffer_position()).map_err(|e| e.to_string())?;
        let event = xml.read_event().map_err(|e| e.to_string())?;
        line += text.as_bytes()[offset..before]
            .iter()
            .filter(|&&c| c == b'\n')
            .count();
        offset = before;
        let open = matches!(event, Event::Start(_));
        let element = match event {
            Event::Start(e) | Event::Empty(e) => e,
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or("unexpected closing tag")?;
                continue;
            }
            Event::Eof => break,
            Event::DocType(_) => return Err("DTD declarations are unsupported".into()),
            Event::Text(t) if depth == 0 && !t.trim_ascii().is_empty() => {
                return Err("text outside document root".into())
            }
            // An entity reference is its own event, not part of the text.
            Event::GeneralRef(_) if depth == 0 => return Err("text outside document root".into()),
            _ => continue,
        };
        let (binding, local) = xml.resolver().resolve_element(element.name());
        let name = local.as_ref();
        if depth == 0 {
            let want = if ext == "slnx" { "Solution" } else { "Project" };
            if root || (!xaml && name != want) {
                return Err("invalid XML document root".into());
            }
            root = true;
        }
        if xaml && !name.contains('.') {
            let qualified = match binding {
                ResolveResult::Bound(ns) => {
                    let ns = ns.as_ref();
                    ns.strip_prefix("clr-namespace:")
                        .or_else(|| ns.strip_prefix("using:"))
                        .map(|p| qualify(p.split(';').next().unwrap_or(""), name))
                }
                ResolveResult::Unbound => Some(name.into()),
                _ => None,
            };
            if let Some(q) = qualified {
                out.types.push((line, q));
            }
        }
        let mut conditional = false;
        let mut include = None;
        let mut static_using = false;
        // Never execute MSBuild or follow a project-supplied import. A
        // non-empty Using item may also carry child Static or Alias metadata.
        if !xaml
            && (name.eq_ignore_ascii_case("Import") || open && name.eq_ignore_ascii_case("Using"))
        {
            out.unknown_imports = true;
        }
        for attr in element.attributes() {
            let attr = attr.map_err(|e| e.to_string())?;
            let key = attr.key.as_ref();
            conditional |= key.eq_ignore_ascii_case("Condition");
            let value = attr
                .normalized_value_with(
                    XmlVersion::Implicit1_0,
                    128,
                    quick_xml::escape::resolve_predefined_entity,
                )
                .map_err(|e| e.to_string())?;
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if !xaml && name.eq_ignore_ascii_case("Using") {
                if key.eq_ignore_ascii_case("Include") {
                    include = Some(value.to_owned());
                } else if key.eq_ignore_ascii_case("Static") {
                    static_using = !value.eq_ignore_ascii_case("false");
                } else if key.eq_ignore_ascii_case("Alias") {
                    // An alias may be generated by a property expression.
                    // Without evaluating MSBuild its name is unknown.
                    let alias = value.strip_prefix('@').unwrap_or(value);
                    if re!(r"^[\p{L}_]\w*$").is_match(alias) {
                        out.aliases.push(alias.to_owned());
                    } else {
                        out.unknown_imports = true;
                    }
                }
            }
            if ext == "vbproj"
                && ((depth == 0 && key.eq_ignore_ascii_case("Sdk"))
                    || (depth == 1 && name == "Sdk" && key == "Name"))
            {
                sdk_project = true;
            }
            if xaml {
                let (ns, local) = xml.resolver().resolve_attribute(attr.key);
                let directive = key == "x:Class"
                    || (local.as_ref() == "Class"
                        && matches!(ns, ResolveResult::Bound(uri) if uri.as_ref() == "http://schemas.microsoft.com/winfx/2006/xaml"));
                if depth == 0 && directive {
                    out.class = Some(value.into());
                    out.types.push((line, value.into()));
                } else if handler_candidate(key) && re!(r"^[\p{L}_]\w*$").is_match(value) {
                    out.handlers.push((line, value.into()));
                }
            } else if ext == "slnx" && name == "Project" && key == "Path" {
                out.projects.push((line, value.into()));
            } else if ext != "slnx" && name == "ProjectReference" && key == "Include" {
                if crate::next::use_family("MSBuild Project") {
                    for item in value.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                        out.projects.push((line, item.into()));
                    }
                } else {
                    out.projects.push((line, value.into()));
                }
            }
        }
        if static_using {
            out.usings.push(include.unwrap_or_default());
        }
        // Only a literal project property can safely qualify VB names.
        // Never evaluate build conditions or property expressions.
        if ext == "vbproj" {
            if depth == 1 {
                property_group = name.eq_ignore_ascii_case("PropertyGroup") && !conditional;
            }
            if name.eq_ignore_ascii_case("RootNamespace") {
                if depth != 2 || !property_group || conditional || !open {
                    ambiguous_root = true;
                } else {
                    let raw = xml.read_text(element.name()).map_err(|e| e.to_string())?;
                    let value = raw.trim().to_lowercase();
                    if !re!(r"^[\p{L}_]\w*(?:\.[\p{L}_]\w*)*$").is_match(&value)
                        || (!out.root_namespace.is_empty() && out.root_namespace != value)
                    {
                        ambiguous_root = true;
                    }
                    out.root_namespace = value;
                    continue; // read_text consumed the matching end tag.
                }
            }
        }
        depth += usize::from(open);
    }
    if !root || depth != 0 {
        return Err("missing or incomplete XML root".into());
    }
    if ambiguous_root {
        out.root_namespace.clear();
    } else if sdk_project && out.root_namespace.is_empty() {
        // SDK projects default to MSBuildProjectName. Respect explicit
        // empty or conditional values above and avoid guessing identifiers.
        if let Some(stem) = std::path::Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
        {
            if re!(r"^[\p{L}_]\w*(?:\.[\p{L}_]\w*)*$").is_match(stem) {
                out.root_namespace = stem.to_lowercase();
            }
        }
    }
    Ok(out)
}

// Event names are framework- and control-specific. Exclude directives,
// namespace declarations and common literal properties. A candidate must
// still resolve to a unique method on the code-behind class.
fn handler_candidate(key: &str) -> bool {
    (!key.contains(':') || key.contains('.'))
        && !matches!(
            key.rsplit('.').next().unwrap_or(key),
            "xmlns"
                | "Name"
                | "Text"
                | "Content"
                | "Tag"
                | "Title"
                | "Header"
                | "ToolTip"
                | "DataContext"
                | "Source"
                | "Style"
                | "Command"
                | "CommandParameter"
                | "Value"
        )
}

// WPF generates the partial class in the VB project's root namespace.
// A matching code-behind file is required. A similarly named class in
// another project must not make an unqualified x:Class appear resolvable.
fn vb_class(idx: &Index<'_>, path: &str, class: &str) -> Option<String> {
    if idx.vb_roots.is_empty() || !crate::next::use_family("XAML") {
        return None;
    }
    let behind = format!("{path}.vb");
    let root = idx.vb_roots.get(behind.as_str())?;
    let key = vb::compiled_name(root, class);
    let ty = idx.get(&key)?;
    (ty.kind == "class" && ty.file_path.as_str() == behind).then_some(key)
}

pub(super) fn resolve<'a>(idx: &Index<'a>, edges: &mut Edges<'a>, text: &str) {
    let file = edges.file;
    let xaml = file.language == "XAML";
    let Ok(data) = scan(&file.path, text, xaml) else {
        return;
    };
    if xaml {
        let Some(doc) = file.symbols.first() else {
            return;
        };
        let rooted = data
            .class
            .as_deref()
            .and_then(|name| vb_class(idx, &file.path, name));
        for (line, name) in data.types {
            let key = if data.class.as_deref() == Some(name.as_str()) {
                rooted.clone().unwrap_or_else(|| name.to_lowercase())
            } else {
                name.to_lowercase()
            };
            if let Some(s) = idx.get(&key).filter(|s| s.kind == "class") {
                edges.add(
                    &doc.id,
                    &s.id,
                    "USES_TYPE",
                    line,
                    &name,
                    "XAML class or element type",
                );
            }
        }
        if let Some(owner) = rooted.or(data.class).filter(|owner| {
            idx.get(&owner.to_lowercase())
                .is_some_and(|s| s.kind == "class")
        }) {
            for (line, name) in data.handlers {
                if let Some(s) = idx
                    .get(&qualify(&owner, &name).to_lowercase())
                    .filter(|s| s.kind == "method")
                {
                    edges.add(
                        &doc.id,
                        &s.id,
                        "CALLS",
                        line,
                        &name,
                        "XAML event handler in code-behind",
                    );
                }
            }
        }
    } else {
        let Some(record) = file
            .symbols
            .iter()
            .find(|s| matches!(s.kind.as_str(), "project" | "solution"))
        else {
            return;
        };
        // CONTAINS is reserved for lexical ownership within a file.
        let reason = if record.kind == "project" {
            "MSBuild ProjectReference"
        } else {
            "Visual Studio solution member"
        };
        for (line, path) in data.projects {
            let item = if record.kind == "project" && crate::next::use_family("MSBuild Project") {
                project_item(&path)
            } else {
                &path
            };
            let Some(key) = project_path(&file.path, item) else {
                continue;
            };
            if let Some(Some(s)) = idx.projects.get(&key) {
                if s.id != record.id {
                    edges.add(&record.id, &s.id, "IMPORTS", line, &path, reason);
                }
            }
        }
    }
}

#[test]
fn xaml_vb_class_uses_the_matching_codebehind_root_only() {
    let mut index = Index::default();
    let ty = Symbol {
        kind: "class".into(),
        file_path: "A/Window.xaml.vb".into(),
        ..Default::default()
    };
    index.vb_roots.insert("A/Window.xaml.vb", "app".into());
    index.names.insert("app.window".into(), Some(&ty));
    assert_eq!(
        vb_class(&index, "A/Window.xaml", "Window").as_deref(),
        Some("app.window")
    );
    assert!(vb_class(&index, "B/Window.xaml", "Window").is_none());
    index.names.insert("app.window".into(), None);
    assert!(vb_class(&index, "A/Window.xaml", "Window").is_none());
    let other = Symbol {
        kind: "class".into(),
        file_path: "B/Window.xaml.vb".into(),
        ..Default::default()
    };
    index.names.insert("app.window".into(), Some(&other));
    assert!(vb_class(&index, "A/Window.xaml", "Window").is_none());
}

#[test]
fn msbuild_literal_project_items_use_reserved_directories_only() {
    let path = "App/UI.csproj";
    let xml = r#"<Project><ItemGroup>
<ProjectReference Include="$(MSBuildProjectDirectory)\..\Library\Lib.csproj; $(MSBuildThisFileDirectory)Sub/Tool.csproj;;$(User)/X.csproj"/>
</ItemGroup></Project>"#;
    let data = scan(path, xml, false).expect("project items");
    let targets = data
        .projects
        .iter()
        .map(|(_, item)| project_path(path, project_item(item)))
        .collect::<Vec<_>>();
    assert_eq!(
        targets,
        vec![
            Some("library/lib.csproj".into()),
            Some("app/sub/tool.csproj".into()),
            None
        ]
    );
    for item in [
        "$(MSBuildProjectDirectory)other/App.csproj",
        "$(MSBuildThisFileDirectory)../../External.csproj",
        "$(MSBuildProjectDirectory)/$(Name)/UI.csproj",
        "*.csproj",
    ] {
        assert!(project_path(path, project_item(item)).is_none());
    }
    let solution = scan(
        "App.slnx",
        r#"<Solution><Project Path="One;Two.csproj"/></Solution>"#,
        false,
    )
    .expect("solution");
    assert_eq!(solution.projects, vec![(1, "One;Two.csproj".into())]);
}
