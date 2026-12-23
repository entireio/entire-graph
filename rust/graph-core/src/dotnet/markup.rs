use super::*;
use quick_xml::{events::Event, name::ResolveResult, NsReader};

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map_or("", |p| p.1)
        .to_ascii_lowercase()
}

pub(super) fn solution(path: &str) -> bool {
    matches!(extension(path).as_str(), "sln" | "slnx")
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
pub(super) struct Markup {
    class: Option<String>,
    types: Vec<(usize, String)>,
    handlers: Vec<(usize, String)>,
    projects: Vec<(usize, String)>,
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
    let mut line = 1;
    let mut offset = 0;
    loop {
        let before = xml.buffer_position();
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
            Event::Text(t) if depth == 0 && !t.as_ref().trim_ascii().is_empty() => {
                return Err("text outside document root".into())
            }
            _ => continue,
        };
        let (binding, local) = xml.resolve_element(element.name());
        let name = std::str::from_utf8(local.as_ref()).map_err(|e| e.to_string())?;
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
                    let ns = String::from_utf8_lossy(ns.as_ref());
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
        for attr in element.attributes() {
            let attr = attr.map_err(|e| e.to_string())?;
            let key = std::str::from_utf8(attr.key.as_ref()).map_err(|e| e.to_string())?;
            let value = attr
                .unescape_value_with(quick_xml::escape::resolve_predefined_entity)
                .map_err(|e| e.to_string())?;
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if xaml {
                let (ns, local) = xml.resolve_attribute(attr.key);
                let directive = key == "x:Class"
                    || (local.as_ref() == b"Class"
                        && matches!(ns, ResolveResult::Bound(uri) if uri.as_ref()==b"http://schemas.microsoft.com/winfx/2006/xaml"));
                if depth == 0 && directive {
                    out.class = Some(value.into());
                    out.types.push((line, value.into()));
                } else if event_name(key) && re!(r"^[\p{L}_]\w*$").is_match(value) {
                    out.handlers.push((line, value.into()));
                }
            } else if (ext == "slnx" && name == "Project" && key == "Path")
                || (ext != "slnx" && name == "ProjectReference" && key == "Include")
            {
                out.projects.push((line, value.into()));
            }
        }
        depth += usize::from(open);
    }
    if !root || depth != 0 {
        return Err("missing or incomplete XML root".into());
    }
    Ok(out)
}

fn event_name(key: &str) -> bool {
    let key = key.rsplit('.').next().unwrap_or(key);
    matches!(
        key,
        "Click"
            | "Clicked"
            | "DoubleTapped"
            | "Tapped"
            | "Loaded"
            | "Unloaded"
            | "Initialized"
            | "Closed"
            | "Closing"
            | "Checked"
            | "Unchecked"
            | "GotFocus"
            | "LostFocus"
            | "KeyDown"
            | "KeyUp"
            | "MouseDown"
            | "MouseUp"
            | "MouseEnter"
            | "MouseLeave"
            | "MouseMove"
            | "MouseDoubleClick"
            | "PointerPressed"
            | "PointerReleased"
            | "Activated"
            | "Deactivated"
            | "Appearing"
            | "Disappearing"
            | "Startup"
            | "Exit"
            | "Navigated"
            | "Drop"
            | "Submit"
            | "Completed"
            | "Pressed"
            | "Released"
    ) || key.ends_with("Changed")
        || key.ends_with("Changing")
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
        for (line, name) in data.types {
            if let Some(s) = idx.get(&name.to_lowercase()).filter(|s| s.kind == "class") {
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
        if let Some(owner) = data.class {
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
        let (kind, reason) = if record.kind == "project" {
            ("IMPORTS", "MSBuild ProjectReference")
        } else {
            ("CONTAINS", "Visual Studio solution member")
        };
        for (line, path) in data.projects {
            let Some(key) = project_path(&file.path, &path) else {
                continue;
            };
            if let Some(Some(s)) = idx.projects.get(&key) {
                if s.id != record.id {
                    edges.add(&record.id, &s.id, kind, line, &path, reason);
                }
            }
        }
    }
}
