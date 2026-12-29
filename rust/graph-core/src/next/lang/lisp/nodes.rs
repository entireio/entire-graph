use super::*;
use Kind::*;

fn clojure_values(n: Node) -> Vec<Node> {
    n.children()
        .into_iter()
        .filter(|c| {
            !matches!(
                c.ty(),
                b"comment" | b"dis_expr" | b"meta_lit" | b"old_meta_lit"
            )
        })
        .collect()
}
fn clojure_symbol(n: Node, src: &[u8]) -> Option<&[u8]> {
    if n.ty() != b"sym_lit" {
        return None;
    }
    // The grammar already separates a namespace. A lone slash is the
    // division function's name, not a trailing namespace delimiter.
    Some(trim(n.field(b"name").unwrap_or(n).text(src)))
}

// A def with a literal fn initializer creates a callable just as defn
// does. Do not infer through factories, quoted forms or reader conditions.
fn function_initializer(values: &[Node], src: &[u8]) -> bool {
    let init = match values {
        [_, _, value] => value,
        [_, _, doc, value] if doc.ty() == b"str_lit" => value,
        _ => return false,
    };
    if values[0].text(src) != b"def" || init.ty() != b"list_lit" {
        return false;
    }
    let terms = clojure_values(*init);
    let Some((head, rest)) = terms.split_first() else {
        return false;
    };
    if head.ty() != b"sym_lit" || !matches!(head.text(src), b"fn" | b"fn*") {
        return false;
    }
    let body = match rest {
        [name, tail @ ..] if name.ty() == b"sym_lit" => tail,
        _ => rest,
    };
    match body {
        [params, ..] if params.ty() == b"vec_lit" => true,
        [_, ..] => body.iter().all(|branch| {
            branch.ty() == b"list_lit"
                && clojure_values(*branch)
                    .first()
                    .is_some_and(|n| n.ty() == b"vec_lit")
        }),
        _ => false,
    }
}

// A DEFN in a quoted example is data. Giving it a declaration can
// make a later call ambiguous with the actual definition. Preserve
// reader conditionals, whose forms can be active in another target.
fn clojure_data(mut n: Node, src: &[u8]) -> bool {
    while let Some(parent) = n.parent() {
        match parent.ty() {
            b"quoting_lit" | b"dis_expr" => return true,
            b"list_lit"
                if clojure_values(parent).first().is_some_and(|head| {
                    matches!(
                        head.text(src),
                        b"quote"
                            | b"comment"
                            | b"clojure.core/comment"
                            | b"cljs.core/comment"
                            | b"clojure.core/quote"
                    )
                }) =>
            {
                return true
            }
            _ => n = parent,
        }
    }
    false
}

fn clojure(n: Node, src: &[u8], _local: bool) -> Option<(Kind, &[u8])> {
    match n.ty() {
        b"list_lit" => {
            let values = clojure_values(n);
            let head = clojure_symbol(*values.first()?, src)?;
            let kind = match head {
                b"defn" | b"defn-" | b"defmacro" | b"defmulti" | b"defmethod" => Function,
                b"def"
                    if n.parent().is_some_and(|p| p.ty() == b"source")
                        && function_initializer(&values, src) =>
                {
                    Function
                }
                b"def" | b"defonce" => Variable,
                b"defrecord" | b"deftype" => Class,
                b"defprotocol" | b"definterface" => Interface,
                _ => return None,
            };
            if crate::next::use_family("Clojure") && clojure_data(n, src) {
                return None;
            }
            Some((kind, clojure_symbol(*values.get(1)?, src)?))
        }
        _ => declaration(n, src, _local),
    }
}

fn clojure_metadata(row: &Row, src: &[u8], mut e: Entity) -> Entity {
    let n = row.node;
    let header = |end: usize| normalize(&String::from_utf8_lossy(&src[n.start()..end]));
    let values = clojure_values(n);
    e.signature = header(
        values
            .get(2)
            .filter(|v| v.ty() == b"vec_lit")
            .unwrap_or(&values[1])
            .end(),
    );
    finish_metadata(src, e)
}

pub(in crate::syntax) const CLOJURE: Rules = Rules {
    declare: clojure,
    metadata: clojure_metadata,
    own_functions: false,
    ..Rules::DEFAULT
};

#[test]
fn clojure_def_requires_direct_function_initializer() {
    let src = br#"(ns sample)
(def ^{:static true} first-item (fn ^:static first-item [xs] (first xs)))
(def run "handler" (fn* ([x] x) ([x y] y)))
(def ordinary (factory (fn [x] x)))
(def quoted '(fn [x] x))
(def foreign (custom/fn [x] x))
(def selector #?(:clj (fn [x] x) :cljs nil))
(defonce initial (fn [x] x))
#?(:clj (def conditional (fn [x] x)))
(defn ^number / [x] x)"#;
    for (path, lang) in [("sample.clj", "Clojure"), ("sample.cljs", "ClojureScript")] {
        let parsed = crate::syntax::parse(path, lang, src);
        let functions: Vec<_> = parsed
            .entities
            .iter()
            .filter(|e| e.kind == "function")
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(functions, ["first-item", "run", "/"]);
        assert!(parsed
            .entities
            .iter()
            .any(|e| e.kind == "variable" && e.name == "selector"));
    }
}

#[test]
fn clojure_example_declarations_do_not_shadow_active_functions() {
    let source = b"(ns example)
(defn render [x] x)
(comment (print '(defn render [x] x)) (defn hidden [] nil))
'(defn fake [] false)
(quote (defn absent [] false))
#_(defn discarded [] false)
#?(:clj (defn conditional [] true))
(do (defn active [] (render 1)))";
    for (path, lang) in [("demo.clj", "Clojure"), ("demo.cljs", "ClojureScript")] {
        let parsed = crate::syntax::parse(path, lang, source);
        let names: Vec<_> = parsed
            .entities
            .iter()
            .filter(|e| e.kind == "function")
            .map(|e| (e.name.as_str(), e.source_start_byte))
            .collect();
        assert_eq!(
            names.iter().map(|x| x.0).collect::<Vec<_>>(),
            ["render", "conditional", "active"]
        );
        assert_eq!(names[0].1, b"(ns example)\n".len());
    }
}
