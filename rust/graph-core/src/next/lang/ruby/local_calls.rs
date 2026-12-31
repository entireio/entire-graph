use super::*;

impl Calls<'_> {
    pub(in crate::edges::full_calls::receivers) fn ruby_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        self.ruby_class_calls(idx, from, emit);
        let mut locals = HashSet::new();
        for re in [
            re!(r"\b([a-z_]\w*)\s*(?:\|\||&&|<<|[+\-*/%])?=(?:[^=~>]|$)"),
            re!(r"=>\s*([a-z_]\w*)"),
        ] {
            locals.extend(
                re.captures_iter(block)
                    .filter_map(|c| c.get(1).map(|m| m.as_str())),
            );
        }
        let params = from
            .signature
            .split_once('(')
            .map(|(_, tail)| tail.split(')').next().unwrap_or_default())
            .or_else(|| {
                re!(r"^def\s+\S+\s+(.*)$")
                    .captures(from.signature.trim())
                    .and_then(|c| c.get(1).map(|m| m.as_str()))
            });
        for args in re!(r"(?:\bdo|\{)\s*\|([^|\n]*)\|")
            .captures_iter(block)
            .filter_map(|c| c.get(1).map(|m| m.as_str()))
            .chain(params)
        {
            for arg in args.split(',') {
                if let Some(name) =
                    re!(r"^[a-z_]\w*").find(arg.trim().trim_start_matches(['*', '&']))
                {
                    locals.insert(name.as_str());
                }
            }
        }
        let mut seen = HashSet::new();
        for m in re!(r"\b[a-z_]\w*[!?]?").find_iter(block) {
            let mut name = m.as_str();
            if name.ends_with('!') && block[m.end()..].starts_with('=') {
                name = &name[..name.len() - 1]
            }
            if from.name == name || locals.contains(name) || seen.contains(name) {
                continue;
            }
            let Some((to, inherited)) = idx.lookup(&from.container_id, name) else {
                continue;
            };
            let before = &block[..m.start()];
            let after = block[m.start() + name.len()..].trim_start_matches([' ', '\t']);
            if before.ends_with(['@','$'])||before.trim_end().ends_with(['.',':'])||before.trim_end_matches([' ','\t']).rsplit(|c:char|!(c.is_lowercase()||crate::unicode::caseless(c))&&c!='_').next()==Some("def")
                ||after.starts_with(':')&&!after.starts_with("::")||after.starts_with('=')&&!after.starts_with("==")
                ||re!(r"^(?:alias|and|begin|break|case|class|def|defined\?|do|else|elsif|end|ensure|false|for|if|in|module|next|nil|not|or|redo|rescue|retry|return|self|super|then|true|undef|unless|until|when|while|yield|require|require_relative|raise|new|lambda|proc|loop|puts|print|attr_accessor|attr_reader|attr_writer|include|extend|private|public|protected|module_function)$").is_match(name){continue}
            seen.insert(name);
            let reason = if inherited {
                "receiver-less Ruby call resolved to a method of the enclosing class (inherited from a base type)"
            } else {
                "receiver-less Ruby call resolved to a method of the enclosing class"
            };
            let mut r = resolved_call(
                from,
                to,
                if inherited { 0.8 } else { 0.85 },
                reason,
                scope(from, to),
                "type_inferred",
            );
            evidence(&mut r, from, "call_site", name);
            emit(r);
        }
        for &(to, site) in idx
            .ruby
            .value_calls
            .get(from.id.as_str())
            .into_iter()
            .flatten()
        {
            if seen.contains(to.name.as_str()) {
                continue;
            }
            let mut r = resolved_call(
                from,
                to,
                0.85,
                "Ruby value expression resolved to a method of the enclosing type",
                scope(from, to),
                "type_inferred",
            );
            evidence(&mut r, from, "call_site", &to.name);
            if let Some(positions) = self.sites {
                positions.token(&r, &to.name, site);
            }
            emit(r);
        }
        for c in re!(r"\b([A-Z]\w*)\s*\.\s*new\b(?:\s*\([^)]*\))?\s*\.\s*([a-z_]\w*[!?]?)")
            .captures_iter(block)
        {
            let Some(ty) = self.named(&c[1]).find(|s| is_type(s)) else {
                continue;
            };
            let Some(to) = idx
                .methods
                .get(ty.id.as_str())
                .and_then(|m| m.get(&c[2]))
                .filter(|s| s.id != from.id)
            else {
                continue;
            };
            let mut r = resolved_call(
                from,
                to,
                0.8,
                "method call resolved via chained constructor type",
                scope(from, to),
                "type_inferred",
            );
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("{}.new().{}", &c[1], &c[2]),
            );
            emit(r);
        }
    }
}

#[test]
fn ruby_value_sends_distinguish_bound_names_and_class_methods() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "values.rb".into(),
            id: "file:values.rb".into(),
            language: "Ruby".into(),
            content: br##"class Entry
  def title; 'ok'; end
  def render; "#{title}"; end
  def options; { :label => title }; end
  def literal; '#{title}'; end
  def argument(title); "#{title}"; end
  def variable; title = 'local'; "#{title}"; end
  def receiver(other); "#{other.title}"; end
  def nested(xs); xs.map { |title| "#{title}" }; end
  def self.wrong_side; "#{title}"; end
  def self.version; '2'; end
  def self.caption; "#{version}"; end
  def key; { title: 1 }; end
  def escaped; "\#{title}"; end
end"##
                .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut pairs = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && matches!(lines.get(&r.to_id), Some(2 | 11)) {
                pairs.push((lines[&r.from_id], lines[&r.to_id]));
            }
        },
        None,
    );
    pairs.sort_unstable();
    assert_eq!(pairs, [(3, 2), (4, 2), (12, 11)]);
}

#[test]
fn ruby_kernel_output_commands_require_the_current_instance_method() {
    if !crate::next::selected("Ruby") {
        return;
    }
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "logger.rb".into(),
            id: "file:logger.rb".into(),
            language: "Ruby".into(),
            content: br#"class Logger
  def puts(msg); @sink << msg; end
  def self.puts(msg); end
  def print(msg); @sink << msg; end
  def render(args)
    time, msg = args
    puts [time, msg].join
    print msg
  end
  def explicit(other); other.puts 'foreign'; end
  def control; 'puts message'; end
  def nested(other); other.instance_eval { puts 'elsewhere' }; end
  def shadow; puts = :value; puts; end
  def delayed; -> { print 'later' }; end
  def self.other_side; print 'kernel'; end
end
class KernelOnly
  def render; puts 'external'; end
end
class Ambiguous
  def print(msg); end
  def print(msg); end
  def render; print 'conflict'; end
end
"#
            .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let methods: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .filter(|s| s.kind == "method")
        .map(|s| (s.id.clone(), (s.start_line, s.name.clone())))
        .collect();
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if let (Some((from, _)), Some((to, name))) =
                (methods.get(&r.from_id), methods.get(&r.to_id))
            {
                if r.kind == "CALLS" && matches!(name.as_str(), "puts" | "print") {
                    edges.push((*from, *to));
                }
            }
        },
        None,
    );
    edges.sort_unstable();
    assert_eq!(edges, [(5, 2), (5, 4)]);
}

#[cfg(test)]
#[path = "phase1.rs"]
mod phase1;
