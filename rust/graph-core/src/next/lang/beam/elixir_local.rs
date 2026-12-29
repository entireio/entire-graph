//! Resolve explicit calls on the current module. Only direct statements
//! inside a function body are considered. A call in quoted syntax or the
//! argument of a macro need not invoke anything at runtime.
use crate::model::Parsed;
use crate::syntax::{Node, View};
use std::collections::{HashMap, HashSet};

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

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if view.root.has_error() || !src.windows(10).any(|s| s == b"__MODULE__") {
        return;
    }
    let Some(sites) = parsed.module_sites.as_ref() else {
        return;
    };
    let names: HashMap<_, _> = parsed
        .entities
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "method" | "function"))
        .filter_map(|e| Some((e.source_start_byte, e.name.rsplit('.').next()?.as_bytes())))
        .collect();
    for module in view.root.children() {
        if !module
            .field(b"target")
            .is_some_and(|n| n.text(src) == b"defmodule")
        {
            continue;
        }
        let Some(body) = module.child(b"do_block") else {
            continue;
        };
        let declarations = arguments(body);
        let mut public = HashMap::<_, Vec<_>>::new();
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
            if let Some(arity) = sites.clauses.get(&decl.start()) {
                public.entry(name).or_default().push((arity, decl.start()));
            }
        }
        for decl in declarations {
            if !names.contains_key(&decl.start()) {
                continue;
            }
            let statements = if let Some(body) = decl.child(b"do_block") {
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
            let mut seen = HashSet::new();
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
    assert_eq!(calls, [(5, 3, 6), (5, 2, 7)]);
}
