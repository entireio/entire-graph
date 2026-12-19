//! Build the graph directly from syntax spans. No provider snapshot or EGR1 input.
use crate::graph::{Builder, Graph};
use crate::input::{self, Span};
use std::collections::HashMap;
use std::io;
use std::path::Path;

// Tags in native/bridge.h.
const FUNCTION: u32 = 1;
const METHOD: u32 = 2;
const TYPE: u32 = 3;
const DIRECT: u32 = 4;
const MEMBER: u32 = 5;
const IMPORT: u32 = 6;
const TOP_LEVEL: usize = usize::MAX;

struct Fact {
    name: Box<str>,
    kind: u32,
    start: u32,
    owner: usize, // index of enclosing declaration in the same file
}

// Copy only the names we retain. Both the source buffer and the native tree
// may be released as soon as this worker finishes a file.
fn extract(data: &[u8], spans: &[Span]) -> Vec<Fact> {
    let mut facts: Vec<Fact> = Vec::with_capacity(spans.len());
    let mut stack: Vec<(u32, usize)> = Vec::new();
    for s in spans {
        // Several typedef names can share one declaration span. Only strict
        // containment creates an owner, so aliases are siblings.
        while stack.last().is_some_and(|&(end, row)| {
            s.start >= end || s.end > end || (s.start == facts[row].start && s.end == end)
        }) {
            stack.pop();
        }
        let Ok(mut name) = std::str::from_utf8(&data[s.name_start as usize..s.name_end as usize])
        else {
            continue;
        };
        if s.kind == IMPORT {
            name = name.trim_matches(['`', '"', '\'', '<', '>']);
        }
        if name.is_empty() {
            continue;
        }
        let owner = match s.kind {
            FUNCTION | METHOD | TYPE => {
                let parent = stack.last().map_or(TOP_LEVEL, |&(_, row)| row);
                stack.push((s.end, facts.len()));
                parent
            }
            DIRECT | MEMBER => {
                let Some(&(_, caller)) = stack
                    .iter()
                    .rev()
                    .find(|&&(_, row)| facts[row].kind != TYPE)
                else {
                    continue;
                };
                caller
            }
            IMPORT => TOP_LEVEL,
            _ => continue,
        };
        facts.push(Fact {
            name: name.into(),
            start: s.start,
            kind: s.kind,
            owner,
        });
    }
    facts
}

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
enum Language {
    C,
    Go,
    Typescript,
}

#[derive(Hash, Eq, PartialEq)]
struct Key<'a> {
    name: &'a str,
    scope: u32,
    language: Language,
    method: bool,
}

struct Location {
    language: Language,
    scopes: [u32; 3],
    nodes: Vec<u32>,
}

impl Location {
    fn keys<'a>(&self, fact: &'a Fact) -> [Key<'a>; 3] {
        self.scopes.map(|scope| Key {
            scope,
            language: self.language,
            name: &fact.name,
            method: matches!(fact.kind, METHOD | MEMBER),
        })
    }
}

pub fn build(root: &Path, jobs: usize) -> io::Result<Graph> {
    let files = input::read(root, jobs, extract)?;
    let builder = resolve(&files)?;
    drop(files);
    Ok(builder.finish())
}

fn resolve(files: &[(String, Vec<Fact>)]) -> io::Result<Builder> {
    if files.len() > u32::MAX as usize / 2 {
        return Err(io::Error::other("too many source files"));
    }
    let mut graph = Builder::default();
    let mut dirs = HashMap::new();
    let mut locations = Vec::with_capacity(files.len());
    // An ambiguous tier is present with value None. Never scan long buckets
    // of common names or resolve through ambiguity to a more distant tier.
    let mut targets: HashMap<Key<'_>, Option<u32>> = HashMap::new();
    let (mut defines, mut contains, mut imports, mut calls, mut unresolved) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    for (i, (path, facts)) in files.iter().enumerate() {
        let language = match path.rsplit('.').next() {
            Some("c" | "h") => Language::C,
            Some("go") => Language::Go,
            Some("ts" | "tsx") => Language::Typescript,
            _ => return Err(io::Error::other(format!("unsupported file: {path:?}"))),
        };
        // Scope zero is global. File and directory ordinals are disjoint.
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let next = (files.len() + dirs.len() + 1) as u32;
        let dir_id = *dirs.entry(dir).or_insert(next);
        let mut loc = Location {
            language,
            scopes: [i as u32 + 1, dir_id, 0],
            nodes: vec![0; facts.len()],
        };
        let file_id = format!("file:{path}");
        for (row, fact) in facts.iter().enumerate() {
            match fact.kind {
                IMPORT => {
                    graph.edge(&file_id, &format!("module:{}", fact.name), "IMPORTS")?;
                    imports += 1;
                }
                FUNCTION | METHOD | TYPE => {
                    let id = format!("sym:{path}:{}:{}:{}", fact.start, fact.kind, fact.name);
                    let node = graph.add_symbol(&id, &fact.name)?;
                    loc.nodes[row] = node;
                    graph.edge(&file_id, &id, "DEFINES")?;
                    defines += 1;
                    if fact.owner != TOP_LEVEL {
                        graph.edge_by_id(loc.nodes[fact.owner], node, "CONTAINS")?;
                        contains += 1;
                    }
                    if fact.kind != TYPE {
                        for key in loc.keys(fact) {
                            targets
                                .entry(key)
                                .and_modify(|v| *v = None)
                                .or_insert(Some(node));
                        }
                    }
                }
                _ => {}
            }
        }
        locations.push(loc);
    }

    // Only after every declaration has been indexed can we prove uniqueness.
    for ((_, facts), loc) in files.iter().zip(locations) {
        for fact in facts {
            if matches!(fact.kind, DIRECT | MEMBER) {
                let nearest = loc.keys(fact).into_iter().find_map(|key| targets.get(&key));
                if let Some(&Some(target)) = nearest {
                    graph.edge_by_id(loc.nodes[fact.owner], target, "CALLS")?;
                    calls += 1;
                } else {
                    unresolved += 1;
                }
            }
        }
    }
    eprintln!(
        "FACTS defines={defines} contains={contains} imports={imports} calls={calls} unresolved={unresolved}"
    );
    Ok(graph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spike_parser::Parser;

    fn parse(path: &str, language: u32, text: &str) -> (String, Vec<Fact>) {
        let mut parser = Parser::new().unwrap();
        let (spans, recovered) = parser.parse(language, text.as_bytes()).unwrap();
        assert!(!recovered);
        (path.to_owned(), extract(text.as_bytes(), spans))
    }

    #[test]
    fn lexical_edges_and_repeated_recursive_calls() {
        let files = [parse(
            "a.ts",
            3,
            "import { x } from './x'; class C { m() { this.m(); this.m(); } } x();",
        )];
        let graph = resolve(&files).unwrap().finish();
        let edges: Vec<_> = graph.edges_by_source().collect();
        assert!(edges.contains(&("file:a.ts", "module:./x", "IMPORTS")));
        let &(class, method, _) = edges.iter().find(|e| e.2 == "CONTAINS").unwrap();
        assert!(class.ends_with(":3:C"));
        assert!(method.ends_with(":2:m"));
        let calls: Vec<_> = edges.into_iter().filter(|e| e.2 == "CALLS").collect();
        assert_eq!(calls, [(method, method, "CALLS"); 2]);
    }

    #[test]
    fn direct_calls_use_nearest_unique_function_within_language() {
        let files = [
            parse(
                "a/foo.go",
                2,
                "package a\nfunc local() {}\nfunc f() { local(); sibling(); ambiguous(); remote(); other(); }",
            ),
            parse(
                "a/lib.go",
                2,
                "package a\nfunc local() {}\nfunc sibling() {}\nfunc ambiguous() {}",
            ),
            parse(
                "a/more.go",
                2,
                "package a\nfunc ambiguous() {}\nfunc (t T) remote() {}",
            ),
            parse(
                "b/b.go",
                2,
                "package b\nfunc sibling() {}\nfunc remote() {}",
            ),
            parse("c.c", 1, "void remote() {} void other() {}"),
        ];
        let graph = resolve(&files).unwrap().finish();
        let targets: Vec<_> = graph
            .edges_by_source()
            .filter(|e| e.2 == "CALLS")
            .map(|e| e.1)
            .collect();
        assert_eq!(targets.len(), 3);
        assert!(targets[0].starts_with("sym:a/foo.go:") && targets[0].ends_with(":local"));
        assert!(targets[1].starts_with("sym:a/lib.go:") && targets[1].ends_with(":sibling"));
        assert!(targets[2].starts_with("sym:b/b.go:") && targets[2].ends_with(":remote"));
    }

    #[test]
    fn typedef_aliases_are_siblings() {
        let files = [parse("a.h", 1, "typedef int A, *B;")];
        let graph = resolve(&files).unwrap().finish();
        assert_eq!(graph.counts(), (3, 2, 2));
        assert!(graph.edges_by_source().all(|e| e.2 == "DEFINES"));
    }
}
