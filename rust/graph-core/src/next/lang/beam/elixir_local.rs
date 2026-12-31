//! Resolve calls to ordinary functions in the enclosing Elixir module.
//! Local dispatch uses name and arity. Remote calls via __MODULE__ can
//! target only public definitions and must be direct body statements.
use crate::model::Parsed;
use crate::syntax::module_sites::{elixir_clause_arity, elixir_head};
use crate::syntax::{Node, View};
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

fn arguments(node: Node) -> Vec<Node> {
    node.children()
        .into_iter()
        .filter(|n| n.ty() != b"comment")
        .collect()
}

fn invoked(call: Node, src: &[u8], builtin: bool) -> Option<(&[u8], usize)> {
    let target = call.field(b"target")?;
    if call.child(b"do_block").is_some() {
        return None;
    }
    let args = arguments(call.child(b"arguments")?);
    if target.ty() == b"dot" && target.field(b"left")?.text(src) == b"__MODULE__" {
        let method = target.field(b"right")?.text(src);
        return Some((method, args.len()));
    }
    if !builtin || target.text(src) != b"apply" {
        return None;
    }
    match args.as_slice() {
        [module, name, list]
            if module.text(src) == b"__MODULE__"
                && name.ty() == b"atom"
                && list.ty() == b"list" =>
        {
            let params = arguments(*list);
            // A cons tail or grouped keyword entries do not establish a
            // one-to-one mapping between named children and arguments.
            if params.iter().any(|n| {
                n.ty() == b"keywords"
                    || n.ty() == b"binary_operator"
                        && n.field(b"operator").is_some_and(|op| op.text(src) == b"|")
            }) {
                return None;
            }
            Some((name.text(src).strip_prefix(b":")?, params.len()))
        }
        _ => None,
    }
}

type Definitions<'a> = HashMap<&'a [u8], Vec<(RangeInclusive<usize>, usize)>>;

// &f(&1, &2) is a function reference, like &f/2. Other expressions,
// such as &f(&1, x), create an anonymous function whose body calls f.
fn direct_capture(node: Node, src: &[u8]) -> bool {
    if !node.text(src).starts_with(b"&") {
        return false;
    }
    let Some(args) = node
        .field(b"operand")
        .filter(|n| n.ty() == b"call")
        .and_then(|n| n.child(b"arguments"))
    else {
        return false;
    };
    let params = arguments(args);
    !params.is_empty()
        && params.iter().enumerate().all(|(i, arg)| {
            arg.ty() == b"unary_operator"
                && arg
                    .text_str(src)
                    .strip_prefix('&')
                    .and_then(|n| n.parse::<usize>().ok())
                    == Some(i + 1)
        })
}

// A plain quote builds data. Only expressions spliced into it are
// evaluated in the enclosing function. Quote options can turn this off,
// and a nested quote establishes its own expansion context.
fn splices(quote: Node, src: &[u8], stack: &mut Vec<(Node, bool)>) {
    if quote.child(b"arguments").is_some() {
        return;
    }
    let Some(body) = quote.child(b"do_block") else {
        return;
    };
    let mut pending = body.children();
    while let Some(n) = pending.pop() {
        if n.ty() == b"call" {
            let target = n.field(b"target").filter(|t| t.ty() == b"identifier");
            match target.map(|t| t.text(src)) {
                Some(b"quote") => continue,
                Some(b"unquote" | b"unquote_splicing") => {
                    if let Some(args) = n.child(b"arguments") {
                        if let [value] = arguments(args).as_slice() {
                            stack.push((*value, false));
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        pending.extend(n.children());
    }
}

fn resolve_local(
    name: &[u8],
    count: usize,
    local: &Definitions,
    owner: (&[u8], usize),
) -> Option<usize> {
    let mut matching = local
        .get(name)?
        .iter()
        .filter(|(range, _)| range.contains(&count));
    let (arity, start) = matching.next()?;
    // Pattern clauses share the first declaration. Overlapping defaults
    // can make the actual callable ambiguous.
    (owner != (name, *arity.end()) && matching.all(|(other, _)| other.end() == arity.end()))
        .then_some(*start)
}

fn local_calls(
    statements: &[Node],
    src: &[u8],
    local: &Definitions,
    owner: (&[u8], usize),
    mut emit: impl FnMut(usize, usize),
) {
    let mut stack: Vec<_> = statements.iter().rev().map(|n| (*n, false)).collect();
    while let Some((node, piped)) = stack.pop() {
        if node.ty() == b"unary_operator" && direct_capture(node, src) {
            continue;
        }
        // A bare name on the right of |> is a unary invocation, even
        // without an argument list. Other bare names can be variables.
        if piped && node.ty() == b"identifier" {
            if let Some(start) = resolve_local(node.text(src), 1, local, owner) {
                emit(start, node.start_line());
            }
        }
        if node.ty() == b"call" {
            let Some(target) = node.field(b"target") else {
                continue;
            };
            if target.ty() == b"identifier" {
                let name = target.text(src);
                if name == b"quote" {
                    splices(node, src, &mut stack);
                    continue;
                }
                if matches!(
                    name,
                    b"def"
                        | b"defimpl"
                        | b"defprotocol"
                        | b"defp"
                        | b"defmodule"
                        | b"defmacro"
                        | b"defmacrop"
                        | b"defguard"
                        | b"defguardp"
                ) {
                    continue;
                }
                // A bare identifier may denote a variable. Only explicit
                // calls with argument syntax establish a function reference.
                if let Some(args) = node
                    .child(b"arguments")
                    .filter(|_| local.contains_key(name))
                {
                    let count = arguments(args).len()
                        + usize::from(piped)
                        + usize::from(node.child(b"do_block").is_some());
                    if let Some(start) = resolve_local(name, count, local, owner) {
                        emit(start, node.start_line());
                    }
                }
            }
        }
        let pipe_target = if node.ty() == b"binary_operator"
            && node
                .field(b"operator")
                .is_some_and(|op| op.text(src) == b"|>")
        {
            node.field(b"right").map(|n| n.start())
        } else {
            None
        };
        stack.extend(
            node.children()
                .into_iter()
                .rev()
                .map(|n| (n, pipe_target == Some(n.start()))),
        );
    }
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if !crate::next::use_family("Elixir") || view.root.has_error() {
        return;
    }
    let current = src.windows(10).any(|s| s == b"__MODULE__");
    let names: HashMap<_, _> = parsed
        .entities
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "method" | "function"))
        .filter_map(|e| Some((e.source_start_byte, e.name.rsplit('.').next()?.as_bytes())))
        .collect();
    let mut modules: Vec<_> = view.root.children().into_iter().rev().collect();
    while let Some(module) = modules.pop() {
        if !module
            .field(b"target")
            .is_some_and(|n| matches!(n.text(src), b"defmodule" | b"defimpl"))
        {
            continue;
        }
        let Some(body) = module.child(b"do_block") else {
            continue;
        };
        let declarations = arguments(body);
        // Only descend into direct declaration items, never quoted or
        // conditionally generated modules. Every implementation has an
        // independent set of locals, even when nested inside a module.
        modules.extend(
            declarations
                .iter()
                .rev()
                .copied()
                .filter(|item| item.ty() == b"call"),
        );
        let mut public = Definitions::new();
        let mut local = Definitions::new();
        let mut owners = HashMap::new();
        let mut builtin = true;
        for decl in &declarations {
            if !decl
                .field(b"target")
                .is_some_and(|n| matches!(n.text(src), b"def" | b"defp"))
            {
                // Imports, use, or a macro can change bare apply/3.
                builtin = false;
                continue;
            }
            let Some(&name) = names.get(&decl.start()) else {
                builtin = false;
                continue;
            };
            builtin &= name != b"apply";
            if let Some(arity) = elixir_clause_arity(*decl, src) {
                if current && decl.field(b"target").is_some_and(|n| n.text(src) == b"def") {
                    public
                        .entry(name)
                        .or_default()
                        .push((arity.clone(), decl.start()));
                }
                owners.insert(decl.start(), (name, *arity.end()));
                local.entry(name).or_default().push((arity, decl.start()));
            }
        }
        for decl in declarations {
            let Some(&owner) = owners.get(&decl.start()) else {
                continue;
            };
            let mut statements = if let Some(body) = decl.child(b"do_block") {
                body.children()
            } else {
                decl.child(b"arguments")
                    .and_then(|args| args.child(b"keywords"))
                    .and_then(|keywords| keywords.child(b"pair"))
                    .filter(|pair| {
                        pair.field(b"key")
                            .is_some_and(|k| k.text_str(src).trim() == "do:")
                    })
                    .and_then(|pair| pair.field(b"value"))
                    .into_iter()
                    .collect()
            };
            // Default expressions are evaluated by the generated lower-
            // arity wrapper. Attribute them to the source declaration.
            if let Some(args) = elixir_head(decl, src).and_then(|head| head.child(b"arguments")) {
                for arg in arguments(args) {
                    if arg.ty() == b"binary_operator"
                        && arg
                            .field(b"operator")
                            .is_some_and(|op| op.text(src) == br"\\")
                    {
                        if let Some(rhs) = arg.field(b"right") {
                            statements.push(rhs);
                        }
                    }
                }
            }
            let mut seen = HashSet::new();
            local_calls(&statements, src, &local, owner, |target, line| {
                if seen.insert(target) {
                    parsed.component_calls.push((decl.start(), target, line));
                }
            });
            if !current {
                continue;
            }
            let mut kernel = builtin;
            for call in statements.into_iter().filter(|n| n.ty() == b"call") {
                if call
                    .field(b"target")
                    .is_some_and(|n| matches!(n.text(src), b"import" | b"use"))
                {
                    kernel = false;
                }
                let Some((name, arity)) = invoked(call, src, kernel) else {
                    continue;
                };
                let Some(options) = public.get(name) else {
                    continue;
                };
                let mut matches = options.iter().filter(|(range, _)| range.contains(&arity));
                let Some(&(_, target)) = matches.next() else {
                    continue;
                };
                // Same-arity clauses may dispatch to different bodies.
                if matches.next().is_none() && seen.insert(target) {
                    parsed
                        .component_calls
                        .push((decl.start(), target, call.start_line()));
                }
            }
        }
    }
}

#[test]
fn elixir_current_module_uses_public_arity_and_literal_names() {
    let src = b"defmodule Orders do
  def cost(), do: 0
  def cost(x), do: x
  defp hidden(), do: 1
  def checkout(name) do
    apply(__MODULE__, :cost, [5])
    __MODULE__.cost()
    __MODULE__.hidden()
    apply(__MODULE__, name, [])
    apply(__MODULE__, :cost, [1,2])
    quote do
      __MODULE__.cost(2)
    end
  end
end
defmodule Other do
  import Kernel, except: [apply: 3]
  def apply(a, b, c), do: {a,b,c}
  def cost(), do: 1
  def checkout() do
    apply(__MODULE__, :cost, [])
  end
end";
    let parsed = crate::syntax::parse("orders.ex", "Elixir", src);
    let line = |at| {
        parsed
            .entities
            .iter()
            .find(|e| e.source_start_byte == at)
            .unwrap()
            .start_line
    };
    let calls: Vec<_> = parsed
        .component_calls
        .iter()
        .map(|&(owner, target, site)| (line(owner), line(target), site))
        .collect();
    // Other.apply/3 is a local definition, not the builtin.
    assert_eq!(calls, [(5, 3, 6), (5, 2, 7), (20, 18, 21)]);
}

#[test]
fn elixir_local_calls_match_declared_arity_and_scope() {
    let src = br#"defmodule A do
  def fetch(x), do: fn y -> fetch(x, y) end
  defp fetch(x, y) when x > 0, do: x + y
  defp fetch(_, _), do: 0
  defp ok?(a, b \\ 1), do: a == b
  def run(x) do
    x |> fetch(2) |> ok?()
    quote do
      fetch(3)
    end
    Remote.fetch(x)
    &fetch(&1)
  end
  def map(x), do: &fetch(&1, x)
end
defmodule B do
  def run(x), do: fetch(x, 1)
end"#;
    let parsed = crate::syntax::parse("local.ex", "Elixir", src);
    let line = |at| {
        parsed
            .entities
            .iter()
            .find(|e| e.source_start_byte == at)
            .unwrap()
            .start_line
    };
    let calls: Vec<_> = parsed
        .component_calls
        .iter()
        .map(|&(a, b, n)| (line(a), line(b), n))
        .collect();
    assert_eq!(calls, [(2, 3, 2), (6, 3, 7), (6, 5, 7), (14, 3, 14)]);
}

#[test]
fn elixir_nested_modules_defaults_pipes_and_splices_are_scoped() {
    let src = br#"defmodule Outer do
  defp wrap(x), do: x
  defmodule Inner do
    defp wrap(x), do: x
    defp seed(), do: 42
    def run(x \\ seed()), do: x |> wrap
    def generate(x) do
      quote do
        wrap(x)
        unquote(seed())
        quote do
          unquote(wrap(x))
        end
      end
    end
    def inert(), do: quote(unquote: false, do: unquote(seed()))
  end
  defimpl Sample do
    def run(x), do: run(x, 1)
    defp run(x, n), do: x + n
    def other(x), do: wrap(x)
  end
end"#;
    let parsed = crate::syntax::parse("inner.ex", "Elixir", src);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let line = |at| {
        parsed
            .entities
            .iter()
            .find(|e| e.source_start_byte == at)
            .unwrap()
            .start_line
    };
    let mut calls: Vec<_> = parsed
        .component_calls
        .iter()
        .map(|&(a, b, n)| (line(a), line(b), n))
        .collect();
    calls.sort_unstable();
    assert_eq!(calls, [(6, 4, 6), (6, 5, 6), (7, 5, 10), (19, 20, 19)]);
}

#[cfg(test)]
#[path = "phase1_beam.rs"]
mod phase1_beam;
