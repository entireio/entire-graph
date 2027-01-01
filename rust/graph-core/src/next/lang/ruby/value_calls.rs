//! Interpolation contents and hash values are masked or resemble bindings
//! in the word scanner. Recover only calls on the current method's self.
use super::*;

type Key<'s> = (Arc<str>, bool, &'s [u8]);

#[derive(Default)]
pub(super) struct Values<'s> {
    declarations: std::collections::HashMap<Key<'s>, Option<usize>>,
    sends: Vec<(usize, Key<'s>, usize)>,
}

impl<'s> Values<'s> {
    pub(super) fn method(&mut self, n: Node, src: &'s [u8], at: &At) {
        let Some(Owner::Path(owner)) = at.owner.as_deref() else {
            return;
        };
        let singleton = match (at.role, n.ty()) {
            (Role::Body, b"method") => false,
            (Role::Singleton(true), b"method") => true,
            (Role::Body, b"singleton_method") if n.field(b"object").is_some_and(is_self) => true,
            _ => return,
        };
        let Some(name) = n.field(b"name") else { return };
        self.declarations
            .entry((owner.clone(), singleton, name.text(src)))
            .and_modify(|start| *start = None)
            .or_insert(Some(n.start()));
        let Some(body) = n.field(b"body") else { return };
        let bytes = body.text(src);
        if !bytes.contains(&b':') && !bytes.windows(2).any(|b| matches!(b, b"#{" | b"=>")) {
            return;
        }
        let mut todo = vec![body];
        let mut candidates = Vec::new();
        let mut bound = HashSet::new();
        while let Some(node) = todo.pop() {
            match node.ty() {
                // Blocks can rebind self. Keep their bindings and sends out.
                b"method" | b"singleton_method" | b"class" | b"module" | b"singleton_class"
                | b"do_block" | b"block" | b"lambda" => continue,
                // Do not infer variable visibility through patterns, capture
                // groups or destructuring.
                b"for"
                | b"exception_variable"
                | b"case_match"
                | b"match_pattern"
                | b"test_pattern"
                | b"regex" => return,
                b"assignment" | b"operator_assignment" => {
                    if let Some(left) = node.field(b"left") {
                        match left.ty() {
                            b"identifier" => {
                                bound.insert(left.text(src));
                            }
                            b"left_assignment_list" | b"destructured_left_assignment" => return,
                            _ => {}
                        }
                    }
                }
                b"pair" => candidates.extend(node.field(b"value").and_then(send)),
                b"interpolation" => {
                    if let [value] = node.children().as_slice() {
                        candidates.extend(send(*value));
                    }
                }
                _ => {}
            }
            todo.extend(node.children());
        }
        if candidates.is_empty() {
            return;
        }
        let params = with_parameters(n, src, &Locals::default());
        for site in candidates.into_iter().rev() {
            let label = site.text(src);
            if !bound.contains(label) && !params.contains(label) {
                self.sends
                    .push((n.start(), (owner.clone(), singleton, label), site.start()));
            }
        }
    }

    // The broad word scan ignores Kernel's output helpers. An actual
    // command with arguments is a method send, even if its name is also
    // a local variable. Only a unique declaration on this instance side
    // can supply a target. Parenthesized calls use the normal call pass.
    pub(super) fn output_command(&mut self, n: Node, src: &'s [u8], at: &At, start: usize) {
        let (Some(name), Some(Owner::Path(owner))) = (n.field(b"method"), at.owner.as_deref())
        else {
            return;
        };
        let label = name.text(src);
        if matches!(label, b"puts" | b"print")
            && n.field(b"arguments")
                .is_some_and(|args| !args.text(src).starts_with(b"("))
        {
            self.sends
                .push((start, (owner.clone(), false, label), name.start()));
        }
    }

    pub(super) fn resolve(self) -> Vec<(usize, usize, usize)> {
        self.sends
            .into_iter()
            .filter_map(|(from, key, site)| {
                let to = self.declarations.get(&key).copied().flatten()?;
                (from != to).then_some((from, to, site))
            })
            .collect()
    }
}

// The receiver in "value.size" can itself be a send. Never use the
// selector on a foreign receiver or interpret a symbol key as a call.
fn send(node: Node) -> Option<Node> {
    let mut n = unwrapped(node)?;
    loop {
        match n.ty() {
            b"identifier" => return Some(n),
            b"call" => match n.field(b"receiver") {
                Some(receiver) if !is_self(receiver) => n = unwrapped(receiver)?,
                _ => return n.field(b"method").filter(|m| m.ty() == b"identifier"),
            },
            b"element_reference" => n = unwrapped(n.field(b"object")?)?,
            _ => return None,
        }
    }
}
