//! Ruby `self.class.<name>` calls from instance methods. The receiver is
//! the enclosing class, so the call binds a class method of that class or
//! of a known superclass, and nothing else. A class is identified by its
//! lexical path, so every reopening contributes. Superclasses come from the
//! class headers in the syntax tree, since the shared hierarchy records no
//! Ruby superclass.
use super::*;
use crate::syntax::ruby_scopes;

#[derive(Default)]
struct Group<'a> {
    /// Class symbol IDs of every reopening.
    ids: Vec<&'a str>,
    /// Class methods may also come from a module or a class-body call.
    open: bool,
    /// A module prepended to the singleton class may override them.
    prepended: bool,
    /// (namespace, spelling) of each superclass a reopening names.
    supers: Vec<(String, String)>,
}

#[derive(Default)]
pub(super) struct Classes<'a> {
    /// Class symbol ID to its lexical path.
    paths: HashMap<&'a str, String>,
    /// Lexical path to the class declared there.
    groups: HashMap<String, Group<'a>>,
    /// Known lexical paths of classes and modules.
    namespaces: HashSet<String>,
    /// Names of classes whose lexical path is unknown.
    unplaced: HashSet<String>,
    /// Method symbol IDs that define a class method.
    class_methods: HashSet<&'a str>,
    /// Instance method ID to the names it calls through `self.class`.
    calls: HashMap<&'a str, Vec<String>>,
    /// Class names, without their scope, whose every class method is unknown.
    unknown: HashSet<String>,
    /// (class name, method name) of class methods that are unknown.
    unknown_methods: HashSet<(String, String)>,
    /// Lexical paths whose ancestors may supply a constant.
    ancestored: HashSet<String>,
    /// Names of namespaces given ancestors by a call outside their body.
    mixed: HashSet<String>,
}

fn join(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_owned()
    } else {
        format!("{namespace}::{name}")
    }
}

impl<'a> Classes<'a> {
    pub(super) fn collect(&mut self, file: &'a File) {
        let facts = ruby_scopes::facts(&file.content);
        let mut at: HashMap<usize, Vec<&'a Symbol>> = HashMap::new();
        for s in &file.symbols {
            at.entry(s.source_start_byte).or_default().push(s);
        }
        let find = |start: &usize, kind: &str| {
            at.get(start)?
                .iter()
                .find(|s| s.kind == kind)
                .map(|s| s.id.as_str())
        };
        let open: HashSet<usize> = facts.open.into_iter().collect();
        let prepended: HashSet<usize> = facts.prepended.into_iter().collect();
        for class in facts.classes {
            let Some(path) = class.path else {
                self.unplaced.insert(class.name);
                continue;
            };
            let group = self.groups.entry(path.clone()).or_default();
            group.open |= open.contains(&class.start);
            group.prepended |= prepended.contains(&class.start);
            group
                .supers
                .extend(class.superclass.map(|s| (class.outer, s)));
            if let Some(id) = find(&class.start, "class") {
                group.ids.push(id);
                self.paths.insert(id, path);
            }
        }
        self.namespaces.extend(facts.namespaces);
        self.ancestored.extend(facts.ancestored);
        self.mixed.extend(facts.mixed);
        for (class, method) in facts.unknown {
            match method {
                Some(method) => self.unknown_methods.insert((class, method)),
                None => self.unknown.insert(class),
            };
        }
        self.class_methods
            .extend(facts.class_methods.iter().filter_map(|m| find(m, "method")));
        for (method, name) in facts.class_calls {
            if let Some(id) = find(&method, "method") {
                self.calls.entry(id).or_default().push(name);
            }
        }
    }

    /// Whether the class method `name` of the class at `path` may be defined,
    /// changed or hidden where the syntax tree cannot place it.
    fn uncertain(&self, path: &str, name: &str) -> bool {
        let leaf = path.rsplit("::").next().unwrap_or(path);
        self.unplaced.contains(leaf)
            || self.unknown.contains(leaf)
            || self
                .unknown_methods
                .contains(&(leaf.to_owned(), name.to_owned()))
    }

    /// Whether the namespace at `path` may have ancestors with constants.
    fn may_inherit_constants(&self, path: &str) -> bool {
        let leaf = path.rsplit("::").next().unwrap_or(path);
        self.ancestored.contains(path) || self.mixed.contains(leaf)
    }

    /// Ruby's lexical constant lookup for a superclass: the first enclosing
    /// namespace, innermost first, that knows the spelling's first segment.
    /// The top level comes after the innermost namespace's ancestors, so a
    /// namespace that may have ancestors leaves a top-level match unknown.
    fn resolve(&self, outer: &str, spelling: &str) -> Option<&str> {
        let leaf = spelling.rsplit("::").next()?;
        if self.unplaced.contains(leaf) {
            // That class may be the one named here.
            return None;
        }
        let found = if let Some(absolute) = spelling.strip_prefix("::") {
            absolute.to_owned()
        } else {
            let first = spelling.split("::").next()?;
            let mut namespace = Some(outer);
            loop {
                let scope = namespace?;
                if scope.is_empty() && !outer.is_empty() && self.may_inherit_constants(outer) {
                    return None;
                }
                if self.namespaces.contains(&join(scope, first)) {
                    break join(scope, spelling);
                }
                namespace = (!scope.is_empty())
                    .then(|| scope.rsplit_once("::").map_or("", |(parent, _)| parent));
            }
        };
        self.groups
            .get_key_value(&found)
            .map(|(path, _)| path.as_str())
    }

    /// The superclass every reopening that names one agrees on.
    fn superclass(&self, group: &Group<'_>) -> Option<&str> {
        let mut resolved = group
            .supers
            .iter()
            .map(|(outer, spelling)| self.resolve(outer, spelling));
        let first = resolved.next()??;
        resolved.all(|other| other == Some(first)).then_some(first)
    }
}

impl Calls<'_> {
    pub(super) fn ruby_class_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        emit: &mut dyn FnMut(Relation),
    ) {
        let ruby = &idx.ruby;
        let Some(names) = ruby.calls.get(from.id.as_str()) else {
            return;
        };
        let Some(start) = ruby.paths.get(from.container_id.as_str()) else {
            return;
        };
        for name in names {
            let mut path = start.as_str();
            for depth in 0..32 {
                let Some(group) = ruby.groups.get(path) else {
                    break;
                };
                if group.prepended || ruby.uncertain(path, name) {
                    break;
                }
                let found: Vec<&Symbol> = self
                    .global
                    .get(name.as_str())
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|s| {
                        group.ids.contains(&s.container_id.as_str())
                            && ruby.class_methods.contains(s.id.as_str())
                    })
                    .collect();
                if let Some(first) = found.first() {
                    // The last definition in one file wins. Across files the
                    // load order, and so the winner, is unknown.
                    if found.iter().all(|s| s.file_path == first.file_path) {
                        let to = found
                            .iter()
                            .max_by_key(|s| s.source_start_byte)
                            .unwrap_or(first);
                        let mut r = resolved_call(
                            from,
                            to,
                            if depth == 0 { 0.88 } else { 0.83 },
                            if depth == 0 {
                                "Ruby self.class call resolved to a class method of the enclosing class"
                            } else {
                                "Ruby self.class call resolved to a class method of a superclass"
                            },
                            if from.file_path == to.file_path {
                                "file"
                            } else {
                                "module"
                            },
                            "type_inferred",
                        );
                        evidence(&mut r, from, "call_site", &format!("self.class.{name}"));
                        emit(r);
                    }
                    break;
                }
                if group.open {
                    break;
                }
                let Some(parent) = ruby.superclass(group) else {
                    break;
                };
                path = parent;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(sources: &[(&str, &str)]) -> Vec<(String, String, f64, String)> {
        calls_parsed(sources, true)
    }

    fn calls_parsed(sources: &[(&str, &str)], clean: bool) -> Vec<(String, String, f64, String)> {
        let files = sources
            .iter()
            .map(|&(path, text)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Ruby".into(),
                content: text.into(),
                ..Default::default()
            })
            .collect();
        let mut inv = Inventory {
            files,
            full: true,
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(!clean || inv.failures.is_empty(), "{:?}", inv.failures);
        let line = |id: &str| {
            inv.files
                .iter()
                .flat_map(|f| &f.symbols)
                .find(|s| s.id == id)
                .map(|s| format!("{}:{}", s.qualified_name, s.start_line))
                .unwrap_or_default()
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && seen.insert(crate::edge_key(&r)) {
                out.push((line(&r.from_id), line(&r.to_id), r.confidence, r.reason));
            }
        });
        out
    }

    fn targets(edges: &[(String, String, f64, String)], from: &str) -> Vec<String> {
        let mut out: Vec<_> = edges
            .iter()
            .filter(|(f, ..)| f.split(':').next() == Some(from))
            .map(|(_, t, ..)| t.clone())
            .collect();
        out.sort();
        out
    }

    const CLIENT: &str = "class Base
  def self.timeout
    30
  end
end

class Client < Base
  def self.limit
    10
  end

  def fetch
    self.class.limit
  end

  def fetch_parens
    self.class.limit()
  end

  def fetch_inherited
    self.class.timeout
  end

  def fetch_missing
    self.class.unknown
  end
end
";

    #[test]
    fn self_class_binds_the_class_method_with_and_without_parentheses() {
        let edges = calls(&[("client.rb", CLIENT)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Client.limit:8"]);
        assert_eq!(targets(&edges, "Client.fetch_parens"), ["Client.limit:8"]);
        let edge = edges
            .iter()
            .find(|(f, ..)| f.starts_with("Client.fetch:"))
            .unwrap();
        assert_eq!(edge.2, 0.88);
        assert_eq!(
            edge.3,
            "Ruby self.class call resolved to a class method of the enclosing class"
        );
    }

    #[test]
    fn self_class_binds_a_superclass_class_method() {
        let edges = calls(&[("client.rb", CLIENT)]);
        assert_eq!(
            targets(&edges, "Client.fetch_inherited"),
            ["Base.timeout:2"]
        );
        let base = "class Base\n  def self.timeout\n    30\n  end\nend\n";
        let client = "class Client < Base\n  def fetch\n    self.class.timeout\n  end\nend\n";
        let edges = calls(&[("base.rb", base), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:2"]);
        let edge = edges
            .iter()
            .find(|(f, ..)| f.starts_with("Client.fetch:"))
            .unwrap();
        assert_eq!(edge.2, 0.83);
    }

    #[test]
    fn self_class_follows_a_qualified_superclass() {
        let api = "module Api\n  class Base\n    def self.timeout\n      30\n    end\n  end\nend\n";
        let other = "class Base\n  def self.timeout\n    1\n  end\nend\n";
        let client = "class Client < Api::Base\n  def fetch\n    self.class.timeout\n  end\nend\n";
        let edges = calls(&[("api.rb", api), ("other.rb", other), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:3"]);
    }

    #[test]
    fn self_class_looks_up_the_superclass_lexically() {
        let top = "class Base\n  def self.timeout\n    1\n  end\nend\n";
        let api = "module Api\n  class Base\n    def self.timeout\n      2\n    end\n  end\nend\n";
        let client = "module Api\n  class Client < Base\n    def fetch\n      self.class.timeout\n    end\n  end\nend\n";
        let edges = calls(&[("top.rb", top), ("api.rb", api), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:3"]);
        // `Api::Base` inside `module Outer` is `Outer::Api::Base` when that exists.
        let nested = "module Outer\n  module Api\n    class Base\n      def self.timeout\n        3\n      end\n    end\n  end\n  \
                      class Client < Api::Base\n    def fetch\n      self.class.timeout\n    end\n  end\nend\n";
        let edges = calls(&[("api.rb", api), ("nested.rb", nested)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:4"]);
        // `::Base` is the top-level class.
        let rooted = client.replace("< Base", "< ::Base");
        let edges = calls(&[("top.rb", top), ("api.rb", api), ("client.rb", &rooted)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:2"]);
    }

    #[test]
    fn self_class_sees_every_reopening_of_a_class() {
        let base = "class Base\n  def self.limit\n    1\n  end\nend\n";
        let client = "class Client < Base\n  def fetch\n    self.class.limit\n  end\nend\n";
        let more = "class Client\n  def self.limit\n    2\n  end\nend\n";
        let edges = calls(&[("base.rb", base), ("client.rb", client), ("more.rb", more)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Client.limit:2"]);
        // An extend in a reopening hides what the superclass would give.
        let extended = "class Client\n  extend Limits\nend\n";
        let edges = calls(&[
            ("base.rb", base),
            ("client.rb", client),
            ("ext.rb", extended),
        ]);
        assert!(targets(&edges, "Client.fetch").is_empty(), "{edges:?}");
        // Two definitions in different files leave the winner unknown.
        let again = "class Client\n  def self.limit\n    3\n  end\nend\n";
        let edges = calls(&[
            ("client.rb", client),
            ("more.rb", more),
            ("again.rb", again),
        ]);
        assert!(targets(&edges, "Client.fetch").is_empty(), "{edges:?}");
    }

    #[test]
    fn a_broken_file_hides_the_classes_it_names() {
        let base = "class Base\n  def self.limit\n    1\n  end\nend\n";
        let client = "class Client < Base\n  def fetch\n    self.class.limit\n  end\nend\n";
        let broken = "class Client\n  def self.limit\n    2\n  end\n  def (\nend\n";
        let edges = calls(&[("base.rb", base), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.limit:2"]);
        let edges = calls_parsed(
            &[
                ("base.rb", base),
                ("client.rb", client),
                ("broken.rb", broken),
            ],
            false,
        );
        assert!(targets(&edges, "Client.fetch").is_empty(), "{edges:?}");
    }

    #[test]
    fn self_class_binds_in_a_parameter_default_and_through_a_top_level_superclass() {
        // A default value is evaluated with the instance as self.
        let code = "class Client\n  def self.limit\n    1\n  end\n  def fetch(n = self.class.limit)\n    n\n  end\nend\n";
        let edges = calls(&[("client.rb", code)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Client.limit:2"]);
        // A module without ancestors leaves the top-level class as the superclass.
        let top = "class Base\n  def self.timeout\n    1\n  end\nend\n";
        let client = "module Api\n  class Client < Base\n    def fetch\n      self.class.timeout\n    end\n  end\nend\n";
        let edges = calls(&[("top.rb", top), ("client.rb", client)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:2"]);
        // `attr_accessor` in `class << self` hides only the names it defines.
        let config = "class Client\n  class << self\n    attr_accessor :config\n    def configure\n      1\n    end\n  end\n  \
                      def run\n    self.class.configure\n    self.class.config\n  end\nend\n";
        let edges = calls(&[("client.rb", config)]);
        assert_eq!(targets(&edges, "Client.run"), ["Client.configure:4"]);
        // Other calls on the class constant leave its class methods known.
        let used = "class Client < Base\n  def fetch\n    self.class.timeout\n  end\nend\nClient.new.fetch\nClient.timeout\n";
        let edges = calls(&[("top.rb", top), ("client.rb", used)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Base.timeout:2"]);
    }

    #[test]
    fn self_class_takes_the_last_definition_in_one_file() {
        let code =
            "class Client\n  def self.limit\n    1\n  end\n  def self.limit\n    2\n  end\n  \
                    def fetch\n    self.class.limit\n  end\nend\n";
        let edges = calls(&[("client.rb", code)]);
        assert_eq!(targets(&edges, "Client.fetch"), ["Client.limit:5"]);
    }

    #[test]
    fn self_class_without_a_class_method_emits_nothing() {
        let edges = calls(&[("client.rb", CLIENT)]);
        assert!(
            targets(&edges, "Client.fetch_missing").is_empty(),
            "{edges:?}"
        );
        for (name, code) in [
            // An instance method of the same name is not a class method.
            (
                "instance",
                "class Other\n  def limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            // A module method is not reachable from the including class.
            (
                "module",
                "module Limits\n  def self.limit\n    1\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            // In a class method, self.class is Class.
            (
                "class_method",
                "class Other\n  def self.limit\n    1\n  end\n  def self.run\n    self.class.limit\n  end\nend\n",
            ),
            // The method may come from the extended module instead.
            (
                "extended",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  extend Limits\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // An unknown superclass may define it.
            (
                "unknown_base",
                "class Other < External\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            // A module prepended to the singleton class runs first.
            (
                "prepended",
                "class Other\n  class << self\n    prepend Wrapper\n  end\n  def self.limit\n    1\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // An included module may add class methods through a hook.
            (
                "included",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  include Limits\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // A class-body call may define the class method.
            (
                "macro",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  scope :limit, -> { all }\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // The superclass may be either of two classes of that name.
            (
                "unplaced_base",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  class Web::Base\n  end\n  \
                 class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            // The block's self is the receiver.
            (
                "instance_eval",
                "class Other\n  def self.limit\n    1\n  end\n  def run(x)\n    x.instance_eval { self.class.limit }\n  end\nend\n",
            ),
            // A definition outside the class body replaces the class method.
            (
                "outside_def",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  def run\n    self.class.limit\n  end\nend\n\
                 def Other.limit\n  2\nend\n",
            ),
            (
                "outside_singleton",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  def run\n    self.class.limit\n  end\nend\n\
                 class << Other\n  def limit\n    2\n  end\nend\n",
            ),
            (
                "outside_class_eval",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  def run\n    self.class.limit\n  end\nend\n\
                 Other.class_eval do\n  def self.limit\n    2\n  end\nend\n",
            ),
            // A call on the class constant can extend it like a bare one.
            (
                "constant_extend",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  Other.extend Limits\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // A parenthesized qualified receiver names the class too.
            (
                "qualified_receiver",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  class Other < ::Base\n    \
                 def (Api::Other).limit\n      2\n    end\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            // A private class method raises on an explicit receiver.
            (
                "private_class_method",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  def self.limit\n    2\n  end\n  \
                 private_class_method :limit\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "private_section",
                "class Other\n  class << self\n    private\n    def limit\n      2\n    end\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "private_def",
                "class Other\n  class << self\n    private def limit\n      2\n    end\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // A plain block in the class body keeps the class as self.
            (
                "block_extend",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  [1].each { extend Limits }\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "block_definition",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  [1].each do\n    \
                 def self.limit\n      2\n    end\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            // The superclass of the enclosing class may supply `Base` before
            // the top level does.
            (
                "ancestor_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Parent\n  class Base\n  end\nend\n\
                 module Api\n  class Outer < Parent\n    class Other < Base\n      def run\n        self.class.limit\n      \
                 end\n    end\n  end\nend\n",
            ),
            // `alias` and `undef` in `class << self` replace or remove it.
            (
                "singleton_alias",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  class << self\n    \
                 def other\n      2\n    end\n    alias limit other\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "singleton_undef",
                "class Other\n  def self.limit\n    1\n  end\n  class << self\n    undef limit\n  end\n  \
                 def run\n    self.class.limit\n  end\nend\n",
            ),
            // Ancestors given from outside the body, or under a condition.
            (
                "outside_include_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\nend\nApi.include Consts\n\
                 module Api\n  class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            (
                "conditional_include_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  include Consts if ENV[\"X\"]\n  \
                 class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            // A constant assigned in the namespace is found before the top level.
            (
                "assigned_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Web\n  Base = Class.new\n  \
                 class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            (
                "qualified_assigned_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Web\nend\nWeb::Base = Class.new\n\
                 module Web\n  class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            (
                "class_eval_include_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\nend\nApi.class_eval { include Consts }\n\
                 module Api\n  class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
            // A block in `class << self` runs on the singleton class.
            (
                "singleton_block",
                "class Base\n  def self.limit\n    1\n  end\nend\nclass Other < Base\n  class << self\n    \
                 [1].each { def limit; 2; end }\n  end\n  def run\n    self.class.limit\n  end\nend\n",
            ),
            (
                "included_constant",
                "class Base\n  def self.limit\n    1\n  end\nend\nmodule Api\n  include Consts\n  \
                 class Other < Base\n    def run\n      self.class.limit\n    end\n  end\nend\n",
            ),
        ] {
            let edges = calls(&[("other.rb", code)]);
            assert!(
                !edges.iter().any(|(_, t, ..)| t.starts_with("Base.limit")
                    || t.starts_with("Other.limit")
                    || t.starts_with("Limits.limit")),
                "{name}: {edges:?}"
            );
        }
    }

    #[test]
    fn self_class_prefers_the_nearest_class_method_and_skips_instance_methods() {
        let code = "class Base\n  def self.limit\n    1\n  end\nend\n\
                    class Client < Base\n  def limit\n    2\n  end\n  def run\n    self.class.limit\n  end\nend\n\
                    class Tight < Base\n  class << self\n    def limit\n      3\n    end\n  end\n  def run\n    self.class.limit\n  end\nend\n";
        let edges = calls(&[("client.rb", code)]);
        assert_eq!(targets(&edges, "Client.run"), ["Base.limit:2"]);
        assert_eq!(targets(&edges, "Tight.run"), ["Tight.limit:16"]);
    }

    #[test]
    fn existing_class_method_forms_still_bind() {
        let code = "class Client\n  def self.limit\n    10\n  end\n  def self.batch\n    limit\n  end\n  \
                    def self.again\n    self.limit\n  end\n  def outside\n    Client.limit\n  end\nend\n";
        let edges = calls(&[("client.rb", code)]);
        for from in ["Client.batch", "Client.again", "Client.outside"] {
            assert_eq!(targets(&edges, from), ["Client.limit:2"], "{from}");
        }
    }
}
