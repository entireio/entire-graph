//! Keep test callback calls separate from ordinary namespace and store calls.
//! Resolve shadowing after the scope pass has seen all declarations.
use super::{member, text, Context, Node, Span};
use std::collections::{HashMap, HashSet};

// Read only the binding patterns of top-level exported declarators. Commas
// in an initializer or a type annotation do not introduce exported names.
pub(crate) fn exported_variables(file: &super::File, timeout_us: Option<u64>) -> Vec<String> {
    let src = &file.content;
    let Some(tree) = super::Scan::parse_tree(file, timeout_us) else {
        return vec![];
    };
    let root = unsafe { super::ts_tree_root_node(tree.0) };
    let mut out = Vec::new();
    for stmt in root.children() {
        if stmt.ty() != b"export_statement" {
            continue;
        }
        let Some(decl) = stmt
            .field(b"declaration")
            .filter(|n| matches!(n.ty(), b"lexical_declaration" | b"variable_declaration"))
        else {
            continue;
        };
        for item in decl.children() {
            if item.ty() == b"variable_declarator" {
                out.extend(
                    super::binding_names(src, item.field(b"name"))
                        .into_iter()
                        .map(str::to_owned),
                );
            }
        }
    }
    out
}

/// Whether `path` is a conventional test file: the engine's one copy of the
/// rule `IsConventionalTestPath` applies in the host, for the spec passes
/// and for test links alike.
pub(crate) fn test_path(path: &str) -> bool {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let Some((base, dirs)) = parts.split_last() else {
        return false;
    };
    if dirs.iter().any(|d| {
        matches!(
            d.to_ascii_lowercase().as_str(),
            "test" | "tests" | "__tests__" | "spec" | "specs" | "testdata"
        )
    }) {
        return true;
    }
    let lower = base.to_ascii_lowercase();
    if lower.contains(".test.") || lower.contains(".spec.") {
        return true;
    }
    if ["_test.go", "_test.py", "_spec.rb", "_test.rs", "_tests.rs"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
        || lower.starts_with("test_") && lower.ends_with(".py")
        || matches!(lower.as_str(), "test.rs" | "tests.rs")
    {
        return true;
    }
    let stem = base.rsplit_once('.').map_or(*base, |(stem, _)| stem);
    stem.ends_with("Test") || stem.ends_with("Tests") || stem.ends_with("TestCase")
}

// Comments are named tree-sitter children, but occupy no argument,
// statement, or array slot. Filter before indexing or enumerating.
fn spec_children(node: Node) -> Vec<Node> {
    let mut children = node.children();
    children.retain(|child| child.ty() != b"comment");
    children
}

fn ungroup(mut n: Node) -> Node {
    while n.ty() == b"parenthesized_expression" {
        let Some(child) = first(n) else { break };
        n = child;
    }
    n
}

fn first(node: Node) -> Option<Node> {
    spec_children(node).first().copied()
}

// Vitest can place literal options between the name and body. A fails
// option changes the expected result, while skip and todo disable the body.
fn spec_body(args: Node, src: &[u8]) -> Option<Node> {
    let args = spec_children(args);
    let cb = *args.get(1)?;
    if cb.ty() != b"object" {
        return Some(cb);
    }
    for option in spec_children(cb) {
        let key = text(src, option.field(b"key")?).trim_matches(['\'', '"']);
        if matches!(key, "skip" | "todo") && option.field(b"value")?.ty() != b"false" {
            return None;
        }
    }
    args.get(2).copied()
}

fn immediate_watch(args: &[Node], src: &[u8]) -> bool {
    let Some(options) = args.get(2).filter(|arg| arg.ty() == b"object") else {
        return false;
    };
    spec_children(*options)
        .into_iter()
        .find_map(|pair| {
            (text(src, pair.field(b"key")?) == "immediate")
                .then(|| pair.field(b"value").is_some_and(|v| v.ty() == b"true"))
        })
        .unwrap_or(false)
}

#[derive(Clone)]
struct Call {
    parts: Vec<String>,
    pos: usize,
    line: usize,
    mount: Option<String>,
    assertion: Option<String>,
}
type Binding = (String, Option<isize>);

pub(crate) struct Subject<'a> {
    pub pos: usize,
    pub line: usize,
    pub detail: String,
    pub local: &'a str,
    pub group: &'a str,
    pub member: &'a str,
}

struct ArgumentUse {
    owner: isize,
    body: isize,
    parameter: Binding,
}
struct Callback {
    assertion: Option<String>,
    hook: Option<(String, usize)>,
    parent: isize,
}
struct TestBody {
    root: String,
    pos: usize,
    scope: isize,
    name: Option<String>,
    body: usize,
}

// Resolve call, apply and bind after hoisted declarations are known.
// Each bind site also identifies the particular function it returns.
struct FunctionArgs {
    id: isize,
    receiver: Option<String>,
    ignored: Vec<isize>,
    forwarded: Vec<(usize, Call)>,
    body: isize,
    scope: isize,
}
fn bind_site(n: Node, src: &[u8]) -> Option<isize> {
    if n.ty() != b"call_expression" {
        return None;
    }
    let property = n.field(b"function")?.field(b"property")?;
    (property.text(src) == b"bind").then_some(property.start() as isize)
}

struct Registration {
    name: String,
    pos: usize,
    // An empty name denotes an immediately invoked body with no suite guard.
    body: Option<isize>,
}

#[derive(Default)]
pub(crate) struct Specs {
    pub(super) has_imports: bool,
    pub defaults: HashSet<String>,
    pub namespaces: HashMap<String, String>,
    tests: HashSet<String>,
    suites: HashSet<String>,
    skipped_until: usize,
    mounts: HashSet<String>,
    assertions: HashSet<String>,
    acts: HashSet<String>,
    apps: HashSet<String>,
    aliases: HashMap<String, String>,
    ordinary_imports: HashSet<String>,
    callbacks: HashMap<isize, Callback>,
    calls: Vec<(isize, Call)>,
    wrappers: HashMap<Binding, Call>,
    helpers: HashMap<Binding, Call>,
    scopes: HashMap<String, Vec<Span>>,
    functions: HashMap<Binding, isize>,
    function_args: Vec<FunctionArgs>,
    app_setups: HashMap<Binding, (String, usize, isize)>,
    parameters: HashMap<isize, Vec<String>>,
    registrations: HashMap<isize, Vec<Registration>>,
    test_bodies: Vec<TestBody>,
}
impl Specs {
    pub(super) fn has_calls(&self) -> bool {
        !self.calls.is_empty()
    }

    pub(crate) fn new<'a>(imports: impl Iterator<Item = (&'a str, &'a str, &'a str)>) -> Self {
        let mut out = Self::default();
        out.acts.insert("act".into());
        out.apps.insert("createApp".into());
        out.assertions
            .extend(["expect", "assert"].map(String::from));
        out.tests.extend(["it", "test", "fit"].map(String::from));
        out.suites
            .extend(["describe", "suite", "xdescribe", "fdescribe"].map(String::from));
        for (local, name, module) in imports {
            out.has_imports = true;
            // Packages can re-export lifecycle hooks (vue-demi, @vue/reactivity,
            // Nuxt #imports). Only relative helpers override the hook spelling.
            if module.starts_with("./") || module.starts_with("../") {
                out.ordinary_imports.insert(local.into());
            }
            out.acts.remove(local);
            out.apps.remove(local);
            if name == "act"
                && matches!(
                    module,
                    "react"
                        | "react-dom/test-utils"
                        | "@testing-library/react"
                        | "react-test-renderer"
                )
            {
                out.acts.insert(local.into());
            }
            if name == "createApp" && matches!(module, "vue" | "@vue/runtime-dom" | "vue-demi") {
                out.apps.insert(local.into());
            }
            out.assertions.remove(local);
            out.tests.remove(local);
            out.suites.remove(local);
            if name != local && !name.is_empty() {
                out.aliases.insert(local.into(), name.into());
            }
            if matches!(module, "vitest" | "@jest/globals") {
                if matches!(name, "expect" | "assert") {
                    out.assertions.insert(local.into());
                }
                if matches!(name, "it" | "test" | "fit") {
                    out.tests.insert(local.into());
                }
                if matches!(name, "describe" | "suite" | "xdescribe" | "fdescribe") {
                    out.suites.insert(local.into());
                }
            }
            if matches!(name, "mount" | "shallowMount") && module == "@vue/test-utils" {
                out.mounts.insert(local.into());
            }
        }
        out
    }
    // Registrations alone do not exercise callbacks. Keep ordinary test
    // helpers, including user-defined wrappers, eligible for coverage.
    fn deferred_callback(&self, n: Node, args: &[Node], index: usize, src: &[u8]) -> bool {
        let Some(f) = n.field(b"function") else {
            return false;
        };
        let key = f.field(b"property").unwrap_or(f);
        let name = match key.ty() {
            b"identifier" => {
                let local = text(src, key);
                if self.ordinary_imports.contains(local) {
                    return false;
                }
                self.aliases.get(local).map_or(local, String::as_str)
            }
            b"property_identifier" => text(src, key),
            _ => return false,
        };
        match name {
            // The getter runs at setup. The handler usually waits for a change.
            "watch" | "$watch" => index != 0 && !immediate_watch(args, src),
            "$on"
            | "$once"
            | "on"
            | "once"
            | "addListener"
            | "addEventListener"
            | "onBeforeMount"
            | "onMounted"
            | "onBeforeUpdate"
            | "onUpdated"
            | "onBeforeUnmount"
            | "onUnmounted"
            | "onActivated"
            | "onDeactivated"
            | "onErrorCaptured"
            | "onRenderTracked"
            | "onRenderTriggered"
            | "onServerPrefetch"
            | "onScopeDispose"
            | "onWatcherCleanup"
            | "onBeforeRouteLeave"
            | "onBeforeRouteUpdate"
            | "fn"
            | "mock"
            | "doMock"
            | "unstable_mockModule"
            | "mockImplementation"
            | "mockImplementationOnce"
            | "mockReturnValue"
            | "mockReturnValueOnce"
            | "mockResolvedValue"
            | "mockResolvedValueOnce"
            | "mockRejectedValue"
            | "mockRejectedValueOnce" => true,
            _ => false,
        }
    }
    fn call(&self, n: Node, src: &[u8]) -> Option<Call> {
        if n.ty() != b"call_expression" {
            return None;
        }
        let f = n.field(b"function")?;
        let args = n.field(b"arguments")?;
        let parts = if f.ty() == b"identifier" {
            vec![text(src, f)]
        } else {
            member(src, f)?
        };
        let mut call = Call {
            parts: parts.into_iter().map(String::from).collect(),
            pos: f.start(),
            line: unsafe { super::super::ts_node_start_point(f).row as usize + 1 },
            mount: None,
            assertion: None,
        };
        if call.parts.len() == 1 && self.mounts.contains(&call.parts[0]) {
            let mut arg = first(args)?;
            if arg.ty() == b"object" {
                for pair in spec_children(arg) {
                    if pair.field(b"key").is_some_and(|k| text(src, k) == "mixins") {
                        let val = pair.field(b"value")?;
                        if val.ty() == b"array" {
                            if let [mixin] = spec_children(val).as_slice() {
                                arg = *mixin;
                                break;
                            }
                        }
                    }
                }
            }
            if arg.ty() == b"identifier" {
                call.mount = Some(text(src, arg).into());
            }
        }
        Some(call)
    }

    // An assertion owns its arguments even when none run. The outer matcher
    // is visited first. The inner expect call must not reactivate data as code.
    fn assertion_call(&mut self, n: Node, src: &[u8], scope: isize) -> Option<()> {
        let f = n.field(b"function")?;
        let mut receiver = f;
        let mut rejects = false;
        let mut resolves = false;
        while receiver.ty() == b"member_expression" {
            match receiver.field(b"property")?.text(src) {
                b"rejects" => rejects = true,
                b"resolves" => resolves = true,
                _ => {}
            }
            receiver = receiver.field(b"object")?;
        }
        let matcher = f.field(b"property").map(|v| text(src, v)).unwrap_or("");
        let outer = receiver.ty() == b"call_expression";
        let mut root = if outer {
            receiver.field(b"function")?
        } else {
            receiver
        };
        let mut poll = false;
        if root.ty() == b"member_expression" {
            match root.field(b"property")?.text(src) {
                b"poll" => poll = true,
                b"soft" => {}
                _ => return None,
            }
            root = root.field(b"object")?;
        }
        if root.ty() != b"identifier" {
            return None;
        }
        let name = text(src, root);
        if !self.assertions.contains(name) {
            return None;
        }
        match self.aliases.get(name).map_or(name, String::as_str) {
            "assert"
                if !outer && matches!(matcher, "throws" | "throw" | "Throw" | "doesNotThrow") =>
            {
                self.invoke_assertion(n, name, src, scope);
            }
            "expect" if outer => {
                if poll
                    || rejects
                    || !resolves
                        && matches!(
                            matcher,
                            "toThrow"
                                | "toThrowError"
                                | "toThrowErrorMatchingSnapshot"
                                | "toThrowErrorMatchingInlineSnapshot"
                        )
                {
                    self.invoke_assertion(receiver, name, src, scope);
                }
                if matcher == "toSatisfy" {
                    self.invoke_assertion(n, name, src, scope);
                }
            }
            _ => {}
        }
        Some(())
    }

    fn invoke_assertion(&mut self, call: Node, name: &str, src: &[u8], scope: isize) {
        let Some(mut arg) = call.field(b"arguments").and_then(first) else {
            return;
        };
        while arg.ty() == b"parenthesized_expression" {
            let Some(inner) = first(arg) else { return };
            arg = inner;
        }
        self.activate_callback(arg, Some(name), src, scope);
    }

    // Link execution to an enclosing test or helper. This never activates
    // registrations, so a nested test cannot become a live test root.
    fn activate_callback(&mut self, arg: Node, assertion: Option<&str>, src: &[u8], scope: isize) {
        match arg.ty() {
            b"identifier" => self.calls.push((
                scope,
                Call {
                    parts: vec![text(src, arg).into()],
                    pos: arg.start(),
                    line: unsafe { super::super::ts_node_start_point(arg).row as usize + 1 },
                    mount: None,
                    assertion: assertion.map(String::from),
                },
            )),
            b"arrow_function" | b"function_expression" | b"function" => {
                self.callbacks.insert(
                    arg.start() as isize,
                    Callback {
                        hook: None,
                        assertion: assertion.map(String::from),
                        parent: scope,
                    },
                );
            }
            _ => {}
        }
    }

    // A Vue setup method runs when its app is mounted, not when it is created.
    fn app_setup(&self, n: Node, src: &[u8]) -> Option<(String, usize, isize)> {
        let f = n.field(b"function").filter(|v| v.ty() == b"identifier")?;
        let name = text(src, f);
        if !self.apps.contains(name) {
            return None;
        }
        let obj = first(n.field(b"arguments")?).filter(|v| v.ty() == b"object")?;
        spec_children(obj).into_iter().find_map(|item| {
            let (key, value) = if item.ty() == b"method_definition" {
                (item.field(b"name")?, item)
            } else {
                (item.field(b"key")?, item.field(b"value")?)
            };
            (key.text(src) == b"setup"
                && matches!(
                    value.ty(),
                    b"method_definition" | b"function" | b"function_expression" | b"arrow_function"
                ))
            .then(|| (name.into(), f.start(), value.start() as isize))
        })
    }
    fn record_function_args(
        &mut self,
        n: Node,
        target: Node,
        property: Option<Node>,
        scope: isize,
        src: &[u8],
    ) {
        let target = ungroup(target);
        let method = property.map_or(b"".as_slice(), |v| v.text(src));
        let id = property.unwrap_or(target).start() as isize;
        let receiver = match target.ty() {
            b"identifier" => Some(text(src, target).into()),
            b"function" | b"function_expression" | b"arrow_function" => None,
            _ => return,
        };
        let scope = if method == b"bind" {
            self.activate_callback(target, None, src, id);
            id
        } else {
            scope
        };
        let Some(args) = n.field(b"arguments") else {
            return;
        };
        let mut args = spec_children(args);
        let mut ignored = Vec::new();
        let mut forwarded = Vec::new();
        if !method.is_empty() {
            for (i, &arg) in args.iter().enumerate() {
                let arg = ungroup(arg);
                if matches!(
                    arg.ty(),
                    b"function" | b"function_expression" | b"arrow_function"
                ) && (i == 0 || method == b"apply")
                {
                    ignored.push(arg.start() as isize);
                }
            }
        }
        let mut skip = usize::from(!method.is_empty());
        if method == b"apply" {
            args = args
                .get(1)
                .map(|&v| ungroup(v))
                .filter(|v| v.ty() == b"array")
                .map(spec_children)
                .unwrap_or_default();
            skip = 0;
        }
        for (index, arg) in args.into_iter().skip(skip).map(ungroup).enumerate() {
            if scope >= 0 {
                let parts = match arg.ty() {
                    b"identifier" => vec![text(src, arg).into()],
                    // An inline callback is identified by its body offset alone.
                    b"function" | b"function_expression" | b"arrow_function" => Vec::new(),
                    _ => continue,
                };
                forwarded.push((
                    index,
                    Call {
                        parts,
                        pos: arg.start(),
                        line: unsafe { super::super::ts_node_start_point(arg).row as usize + 1 },
                        mount: None,
                        assertion: None,
                    },
                ));
            }
        }
        if !ignored.is_empty() || !forwarded.is_empty() {
            self.function_args.push(FunctionArgs {
                id,
                receiver,
                body: target.start() as isize,
                ignored,
                forwarded,
                scope,
            });
        }
    }

    // Synchronous invocations can run during registration or inside a test.
    // Only iterators consume argument handling. Calling the receiver of
    // .call or .apply leaves its ordinary callback arguments to the visitor.
    fn synchronous_invocation(&mut self, n: Node, src: &[u8], scope: isize) -> bool {
        let Some(mut target) = n.field(b"function") else {
            return false;
        };
        let mut iterator = false;
        if target.ty() == b"member_expression" {
            let Some(property) = target.field(b"property") else {
                return false;
            };
            let Some(obj) = target.field(b"object") else {
                return false;
            };
            match property.text(src) {
                b"call" | b"apply" | b"bind" => {
                    self.record_function_args(n, obj, Some(property), scope, src);
                    if property.text(src) == b"bind" {
                        return false;
                    }
                    target = obj;
                }
                b"forEach" | b"map" | b"flatMap" | b"filter" | b"some" | b"every" | b"find"
                | b"findIndex" | b"findLast" | b"findLastIndex" | b"reduce" | b"reduceRight" => {
                    let Some(args) = n.field(b"arguments").map(spec_children) else {
                        return true;
                    };
                    let reduce = matches!(property.text(src), b"reduce" | b"reduceRight");
                    let obj = ungroup(obj);
                    if obj.ty() == b"array" {
                        let elements = spec_children(obj);
                        // Unlike the other iterators, the find family visits holes.
                        // Match a comma token, not a comma inside a comment.
                        if elements.is_empty()
                            && !(property.text(src).starts_with(b"find")
                                && obj.all_children().iter().any(|c| c.ty() == b","))
                        {
                            return true;
                        }
                        // Without an initial value, the first present element seeds
                        // the accumulator. Holes are skipped and a spread has unknown length.
                        if reduce
                            && elements.len() == 1
                            && elements[0].ty() != b"spread_element"
                            && args.len() < 2
                        {
                            return true;
                        }
                    }
                    let Some(&arg) = args.first() else {
                        return true;
                    };
                    iterator = true;
                    target = arg;
                }
                _ => return false,
            }
        } else if !matches!(
            target.ty(),
            b"call_expression"
                | b"parenthesized_expression"
                | b"arrow_function"
                | b"function_expression"
                | b"function"
        ) {
            return false; // Ordinary direct calls are resolved by the main visitor.
        }
        while target.ty() == b"parenthesized_expression" {
            let Some(child) = first(target) else {
                return iterator;
            };
            target = child;
        }
        if let Some(id) = bind_site(target, src) {
            self.callbacks.insert(
                id,
                Callback {
                    parent: scope,
                    hook: None,
                    assertion: None,
                },
            );
            return iterator;
        }
        let pos = target.start();
        let (name, body) = match target.ty() {
            b"identifier" => (text(src, target).into(), None),
            b"function" | b"function_expression" | b"arrow_function" => {
                (String::new(), Some(pos as isize))
            }
            _ => return iterator,
        };
        self.registrations
            .entry(scope)
            .or_default()
            .push(Registration { name, pos, body });
        if scope >= 0 {
            self.activate_callback(target, None, src, scope);
        }
        iterator
    }

    pub(super) fn visit(&mut self, n: Node, parent: Node, src: &[u8], ctx: &Context) {
        // Source-order traversal visits the suite call before all its children.
        if n.start() < self.skipped_until {
            return;
        }
        if matches!(
            n.ty(),
            b"function_declaration" | b"function_expression" | b"arrow_function" | b"function"
        ) {
            let params = if let Some(args) = n.field(b"parameters") {
                spec_children(args)
            } else {
                n.field(b"parameter").into_iter().collect()
            };
            if !params.is_empty() {
                self.parameters.insert(
                    n.start() as isize,
                    params
                        .into_iter()
                        .map(|arg| {
                            let arg = arg.field(b"pattern").unwrap_or(arg);
                            if arg.ty() == b"identifier" {
                                text(src, arg).into()
                            } else {
                                String::new()
                            }
                        })
                        .collect(),
                );
            }
        }
        match n.ty() {
            b"import_clause" => {
                for item in spec_children(n) {
                    match item.ty() {
                        b"identifier" => {
                            self.defaults.insert(text(src, item).into());
                        }
                        b"namespace_import"
                            if !parent.all_children().iter().any(|c| c.ty() == b"type") =>
                        {
                            if let (Some(name), Some(module)) = (
                                first(item).filter(|v| v.ty() == b"identifier"),
                                parent.field(b"source"),
                            ) {
                                self.namespaces.insert(
                                    text(src, name).into(),
                                    text(src, module).trim_matches(['\'', '"']).into(),
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            b"function_declaration" | b"variable_declarator" => {
                let Some(name) = n.field(b"name").filter(|v| v.ty() == b"identifier") else {
                    return;
                };
                let key = (text(src, name).into(), Some(ctx.lexical.0));
                let mut function = n;
                if n.ty() == b"variable_declarator" {
                    if !parent.text(src).starts_with(b"const") {
                        return;
                    }
                    let Some(val) = n.field(b"value") else { return };
                    if let Some(id) = bind_site(val, src) {
                        self.functions.insert(key, id);
                        return;
                    }
                    if let Some(call) = self.call(val, src) {
                        if let Some(setup) = self.app_setup(val, src) {
                            self.app_setups.insert(key.clone(), setup);
                        }
                        self.wrappers.insert(key, call);
                        return;
                    }
                    function = val;
                }
                if matches!(
                    function.ty(),
                    b"function_declaration"
                        | b"function_expression"
                        | b"function"
                        | b"arrow_function"
                ) {
                    self.functions
                        .insert(key.clone(), function.start() as isize);
                }
                let Some(mut body) = function.field(b"body") else {
                    return;
                };
                if body.ty() == b"statement_block" {
                    let Some(&last) = spec_children(body).last() else {
                        return;
                    };
                    if last.ty() != b"return_statement" {
                        return;
                    }
                    let Some(val) = first(last) else {
                        return;
                    };
                    body = val;
                }
                if let Some(call) = self.call(body, src).filter(|call| call.mount.is_some()) {
                    self.helpers.insert(key, call);
                }
            }
            b"call_expression" => {
                if let Some((name, _, body)) = n
                    .field(b"function")
                    .filter(|f| {
                        f.field(b"property")
                            .is_some_and(|prop| prop.text(src) == b"mount")
                    })
                    .and_then(|f| f.field(b"object"))
                    .filter(|v| v.ty() == b"call_expression")
                    .and_then(|v| self.app_setup(v, src))
                {
                    self.callbacks.insert(
                        body,
                        Callback {
                            parent: ctx.function.0,
                            assertion: Some(name),
                            hook: None,
                        },
                    );
                }
                let iterator = self.synchronous_invocation(n, src, ctx.function.0);
                if !iterator
                    && ctx.function.0 >= 0
                    && self.assertion_call(n, src, ctx.function.0).is_none()
                {
                    if let Some(f) = n.field(b"function").map(ungroup) {
                        self.record_function_args(n, f, None, ctx.function.0, src);
                    }
                    if let Some(args) = n.field(b"arguments") {
                        let mut args = spec_children(args);
                        if n.field(b"function")
                            .and_then(|f| f.field(b"property"))
                            .is_some_and(|prop| prop.text(src) == b"apply")
                        {
                            if let Some(&list) = args.get(1).filter(|v| v.ty() == b"array") {
                                args = spec_children(list);
                            }
                        }
                        for (index, arg) in args.iter().copied().map(ungroup).enumerate() {
                            if matches!(
                                arg.ty(),
                                b"arrow_function" | b"function_expression" | b"function"
                            ) {
                                let hook = if self.deferred_callback(n, &args, index, src) {
                                    let Some(f) =
                                        n.field(b"function").filter(|f| f.ty() == b"identifier")
                                    else {
                                        continue;
                                    };
                                    // Resolve local shadowing after all declarations are known.
                                    Some((text(src, f).into(), f.start()))
                                } else {
                                    None
                                };
                                self.callbacks.insert(
                                    arg.start() as isize,
                                    Callback {
                                        assertion: None,
                                        hook,
                                        parent: ctx.function.0,
                                    },
                                );
                            }
                        }
                    }
                }
                // For .each and .for the outer call supplies the callback.
                // Keep modifiers such as test.only.failing.each on the target.
                let Some(call) = self.call(n, src).or_else(|| {
                    let function = n.field(b"function")?;
                    let mut inner = self.call(function, src)?;
                    if inner.parts.len() < 2
                        || !matches!(inner.parts.last()?.as_str(), "each" | "for")
                        || !(self.suites.contains(&inner.parts[0])
                            || self.tests.contains(&inner.parts[0]))
                    {
                        return None;
                    }
                    if function
                        .field(b"arguments")
                        .and_then(first)
                        .is_some_and(|rows| rows.ty() == b"array" && first(rows).is_none())
                    {
                        return None;
                    }
                    inner.parts.pop();
                    Some(inner)
                }) else {
                    return;
                };
                let root = &call.parts[0];
                let test = self.tests.contains(root);
                let suite = self.suites.contains(root);
                if (test || suite)
                    && (self.aliases.get(root).unwrap_or(root) == "xdescribe"
                        || call.parts[1..]
                            .iter()
                            .any(|part| matches!(part.as_str(), "skip" | "todo")))
                {
                    self.skipped_until = n.end();
                    return;
                }
                if test
                    && !call.parts[1..].iter().all(|m| {
                        matches!(
                            m.as_str(),
                            "only" | "concurrent" | "sequential" | "fails" | "failing"
                        )
                    })
                {
                    return;
                }
                if test || suite {
                    if let Some(cb) = n
                        .field(b"arguments")
                        .and_then(|a| spec_body(a, src))
                        .map(ungroup)
                        .filter(|cb| {
                            (test && bind_site(*cb, src).is_some())
                                || cb.ty() == b"identifier"
                                || matches!(
                                    cb.ty(),
                                    b"arrow_function" | b"function_expression" | b"function"
                                )
                        })
                    {
                        // Neither suites nor nested tests run as inline helper callbacks.
                        self.callbacks.remove(&(cb.start() as isize));
                        if test {
                            self.test_bodies.push(TestBody {
                                root: root.clone(),
                                pos: call.pos,
                                scope: ctx.function.0,
                                name: (cb.ty() == b"identifier").then(|| text(src, cb).into()),
                                body: bind_site(cb, src).map_or(cb.start(), |id| id as usize),
                            });
                        } else {
                            if cb.ty() == b"identifier" {
                                // Resolve describe(title, register) only if the suite itself is live.
                                self.registrations
                                    .entry(cb.start() as isize)
                                    .or_default()
                                    .push(Registration {
                                        name: text(src, cb).into(),
                                        pos: cb.start(),
                                        body: None,
                                    });
                            }
                            self.registrations.entry(ctx.function.0).or_default().push(
                                Registration {
                                    name: root.clone(),
                                    pos: call.pos,
                                    body: Some(cb.start() as isize),
                                },
                            );
                        }
                    }
                } else {
                    if call.parts.len() == 1 {
                        self.registrations
                            .entry(ctx.function.0)
                            .or_default()
                            .push(Registration {
                                name: root.clone(),
                                pos: call.pos,
                                body: None,
                            });
                    }
                    if ctx.function.0 >= 0 {
                        self.calls.push((ctx.function.0, call));
                    }
                }
            }
            _ => {}
        }
    }
    pub(super) fn scopes(&mut self, hidden: &[(&str, Span, Option<usize>)]) {
        for &(name, span, _) in hidden {
            self.scopes.entry(name.into()).or_default().push(span)
        }
        // Preserve ordinary object methods. On a function, thisArg is data.
        // apply passes an argument list, so only callbacks inside it can run.
        let mut arguments = Vec::new();
        for site in std::mem::take(&mut self.function_args) {
            let mut body = site.body;
            let mut act = false;
            if let Some(name) = &site.receiver {
                let binding = self.binding(name, site.id as usize);
                if binding.1.is_none() && self.acts.contains(name) {
                    act = true;
                } else if let Some(&target) = self.functions.get(&binding) {
                    body = target;
                } else {
                    continue;
                }
            }
            // Replace provisional inline callbacks with the same invocation
            // evidence required for named arguments of a known helper.
            for (index, call) in site.forwarded {
                let inline = call.parts.is_empty();
                if inline {
                    self.callbacks.remove(&(call.pos as isize));
                }
                if act {
                    if index == 0 {
                        if inline {
                            self.callbacks.insert(
                                call.pos as isize,
                                Callback {
                                    parent: site.scope,
                                    hook: None,
                                    assertion: None,
                                },
                            );
                        } else {
                            self.calls.push((site.scope, call));
                        }
                    }
                    continue;
                }
                let Some(param) = self
                    .parameters
                    .get(&body)
                    .and_then(|params| params.get(index))
                    .filter(|name| !name.is_empty())
                else {
                    continue;
                };
                arguments.push(ArgumentUse {
                    owner: site.scope,
                    body: call.pos as isize,
                    parameter: (param.clone(), Some(body)),
                });
                if !inline {
                    // Give a named argument the same execution point as an inline body.
                    self.calls.push((call.pos as isize, call));
                }
            }
            for id in site.ignored {
                self.callbacks.remove(&id);
            }
        }
        // Registration starts at module scope. Follow synchronous callbacks,
        // unshadowed suites and direct local calls after resolving hoisted names.
        let mut reached = HashSet::new();
        let mut stack = vec![-1];
        while let Some(scope) = stack.pop() {
            if !reached.insert(scope) {
                continue;
            }
            for call in self.registrations.get(&scope).into_iter().flatten() {
                match call.body {
                    Some(body)
                        if call.name.is_empty()
                            || self.binding(&call.name, call.pos).1.is_none() =>
                    {
                        stack.push(body)
                    }
                    None => stack.extend(
                        self.functions
                            .get(&self.binding(&call.name, call.pos))
                            .copied(),
                    ),
                    _ => {}
                }
            }
        }
        // Resolve named callbacks after all declarations and live registrations are known.
        let mut roots = HashSet::new();
        for t in &self.test_bodies {
            if !reached.contains(&t.scope) || self.binding(&t.root, t.pos).1.is_some() {
                continue;
            }
            if let Some(name) = &t.name {
                if let Some(&body) = self.functions.get(&self.binding(name, t.body)) {
                    roots.insert(body);
                }
            } else {
                roots.insert(t.body as isize);
            }
        }
        self.keep_test_calls(roots, arguments);
    }
    fn binding(&self, name: &str, pos: usize) -> Binding {
        (
            name.into(),
            self.scopes
                .get(name)
                .into_iter()
                .flatten()
                .filter(|s| s.contains(pos))
                .map(|s| s.0)
                .max(),
        )
    }
    fn mounted<'a>(&'a self, call: &'a Call) -> Option<&'a str> {
        if call.parts.len() != 1 {
            return None;
        }
        let call = self
            .helpers
            .get(&self.binding(&call.parts[0], call.pos))
            .unwrap_or(call);
        let local = call.mount.as_deref()?;
        (self.binding(&call.parts[0], call.pos).1.is_none()
            && self.binding(local, call.pos).1.is_none())
        .then_some(local)
    }
    // Inline callbacks belong to the enclosing test or helper. Deferred hooks
    // have no such owner unless a local declaration shadows the hook.
    fn call_owner(&self, mut id: isize) -> Option<isize> {
        while let Some(cb) = self.callbacks.get(&id) {
            if cb
                .assertion
                .as_ref()
                .is_some_and(|name| self.binding(name, id as usize).1.is_some())
            {
                return None;
            }
            if let Some((name, pos)) = &cb.hook {
                self.binding(name, *pos).1?;
            }
            id = cb.parent;
        }
        Some(id)
    }

    fn keep_test_calls(&mut self, roots: HashSet<isize>, arguments: Vec<ArgumentUse>) {
        // Executing a helper can exercise a subject, but cannot register
        // another test. Follow only direct calls to lexical local functions.
        let mut forwarded: HashMap<isize, Vec<ArgumentUse>> = HashMap::new();
        for arg in arguments {
            if let Some(owner) = self.call_owner(arg.owner) {
                forwarded.entry(owner).or_default().push(arg);
            }
        }
        let mut invocations: HashMap<isize, Vec<Binding>> = HashMap::new();
        let mut helpers: HashMap<isize, Vec<isize>> = HashMap::new();
        let mut calls = Vec::new();
        for (scope, call) in std::mem::take(&mut self.calls) {
            // Hoisted declarations can shadow the assertion itself.
            if call
                .assertion
                .as_ref()
                .is_some_and(|name| self.binding(name, call.pos).1.is_some())
            {
                continue;
            }
            let Some(owner) = self.call_owner(scope) else {
                continue;
            };
            if let [name] = call.parts.as_slice() {
                let binding = self.binding(name, call.pos);
                if let Some(&target) = self.functions.get(&binding) {
                    helpers.entry(owner).or_default().push(target);
                } else if binding.1.is_some() {
                    invocations.entry(owner).or_default().push(binding);
                }
            } else if let [name, method] = call.parts.as_slice() {
                if method == "mount" {
                    if let Some((root, pos, body)) =
                        self.app_setups.get(&self.binding(name, call.pos))
                    {
                        if self.binding(root, *pos).1.is_none() {
                            helpers.entry(owner).or_default().push(*body);
                        }
                    }
                }
            }
            calls.push((owner, call));
        }
        // A callback needs both a live argument site and a live invocation
        // of its lexical parameter. Either can be reached first. Each body
        // enters the traversal once, even through recursive helpers.
        let mut invoked = HashSet::new();
        let mut waiting: HashMap<Binding, Vec<isize>> = HashMap::new();
        let mut active = HashSet::new();
        let mut pending: Vec<_> = roots.iter().copied().collect();
        while let Some(owner) = pending.pop() {
            if active.insert(owner) {
                pending.extend(helpers.remove(&owner).unwrap_or_default());
                for binding in invocations.remove(&owner).unwrap_or_default() {
                    pending.extend(waiting.remove(&binding).unwrap_or_default());
                    invoked.insert(binding);
                }
                for arg in forwarded.remove(&owner).unwrap_or_default() {
                    if invoked.contains(&arg.parameter) {
                        pending.push(arg.body);
                    } else {
                        waiting.entry(arg.parameter).or_default().push(arg.body);
                    }
                }
            }
        }
        // Prefer existing direct test evidence, including a setup() call
        // that already identifies the component returned by its helper.
        let mut indirect = Vec::new();
        for (owner, call) in calls {
            if roots.contains(&owner) {
                self.calls.push((owner, call));
            } else if active.contains(&owner) {
                indirect.push((owner, call));
            }
        }
        self.calls.extend(indirect);
    }
    pub(crate) fn subjects(&self) -> impl Iterator<Item = Subject<'_>> {
        self.calls.iter().filter_map(|(_, call)| {
            let root = &call.parts[0];
            let key = self.binding(root, call.pos);
            let mut subject = Subject {
                pos: call.pos,
                line: call.line,
                detail: call.parts.join("."),
                local: "",
                group: "",
                member: "",
            };
            match call.parts.as_slice() {
                [_] => {
                    if let Some(local) = self.mounted(call) {
                        subject.local = local;
                        subject.group = "mount";
                        subject.detail += &format!("({local})");
                    } else if key.1.is_none() {
                        subject.local = root
                    }
                }
                [_, member] if key.1.is_none() && self.namespaces.contains_key(root) => {
                    subject.local = root;
                    subject.member = member;
                }
                [_, group, member] => {
                    subject.group = group;
                    subject.member = member;
                    if group == "vm" {
                        let wrapper = self.wrappers.get(&key).filter(|w| w.pos < call.pos)?;
                        subject.local = self.mounted(wrapper)?;
                    } else if key.1.is_none() {
                        subject.local = root
                    }
                }
                _ => {}
            }
            Some(subject)
        })
    }
}
