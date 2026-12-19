use std::collections::HashMap;
use std::io;
use std::rc::Rc;

type Id = u32;

#[derive(Default)]
struct Interner {
    ids: HashMap<Rc<str>, Id>,
    strings: Vec<Rc<str>>,
}

impl Interner {
    fn intern(&mut self, text: &str) -> io::Result<Id> {
        if let Some(&id) = self.ids.get(text) {
            return Ok(id);
        }
        let id = Id::try_from(self.strings.len())
            .map_err(|_| io::Error::other("too many distinct strings"))?;
        let key = Rc::<str>::from(text);
        self.strings.push(key.clone());
        self.ids.insert(key, id);
        Ok(id)
    }
}

struct Edge {
    from: Id,
    to: Id,
    kind: Id,
}

// Each row occupies a contiguous range in entries. Only the outgoing
// adjacency needs the relation type for the lossless topology dump.
struct Rows<T> {
    offsets: Vec<u32>,
    entries: Vec<T>,
}

impl<T: Copy + Default> Rows<T> {
    fn build(nodes: usize, edges: &[Edge], project: impl Fn(&Edge) -> (Id, T)) -> Self {
        let mut offsets = vec![0u32; nodes + 1];
        for edge in edges {
            offsets[project(edge).0 as usize] += 1;
        }
        for i in 1..offsets.len() {
            offsets[i] += offsets[i - 1];
        }
        // Count backwards from each row's end. This preserves stream order
        // and leaves the start offsets in place without a second cursor array.
        let mut entries = vec![T::default(); edges.len()];
        for edge in edges.iter().rev() {
            let (node, entry) = project(edge);
            let cursor = &mut offsets[node as usize];
            *cursor -= 1;
            entries[*cursor as usize] = entry;
        }
        Self { offsets, entries }
    }

    fn row(&self, index: usize) -> &[T] {
        &self.entries[self.offsets[index] as usize..self.offsets[index + 1] as usize]
    }
}

#[derive(Default)]
pub struct Builder {
    nodes: Interner,
    kinds: Interner,
    symbols: HashMap<Box<str>, Vec<Id>>,
    symbol_count: usize,
    edges: Vec<Edge>,
}

impl Builder {
    pub fn symbol(&mut self, id: &str, name: &str) -> io::Result<()> {
        self.add_symbol(id, name).map(drop)
    }

    pub fn add_symbol(&mut self, id: &str, name: &str) -> io::Result<Id> {
        let node = self.nodes.intern(id)?;
        self.symbol_count += 1;
        if let Some(bucket) = self.symbols.get_mut(name) {
            bucket.push(node);
        } else {
            self.symbols.insert(name.into(), vec![node]);
        }
        Ok(node)
    }

    pub fn edge(&mut self, from: &str, to: &str, kind: &str) -> io::Result<()> {
        let from = self.nodes.intern(from)?;
        let to = self.nodes.intern(to)?;
        self.edge_by_id(from, to, kind)
    }

    // Both endpoints must have come from this builder.
    pub fn edge_by_id(&mut self, from: Id, to: Id, kind: &str) -> io::Result<()> {
        if self.edges.len() == u32::MAX as usize {
            return Err(io::Error::other("too many edges"));
        }
        self.edges.push(Edge {
            from,
            to,
            kind: self.kinds.intern(kind)?,
        });
        Ok(())
    }

    pub fn finish(self) -> Graph {
        let n = self.nodes.strings.len();
        Graph {
            nodes: self.nodes,
            kinds: self.kinds,
            symbols: self.symbols,
            symbol_count: self.symbol_count,
            outgoing: Rows::build(n, &self.edges, |e| (e.from, (e.to, e.kind))),
            incoming: Rows::build(n, &self.edges, |e| (e.to, e.from)),
        }
    }
}

pub struct Graph {
    nodes: Interner,
    kinds: Interner,
    symbols: HashMap<Box<str>, Vec<Id>>,
    symbol_count: usize,
    outgoing: Rows<(Id, Id)>,
    incoming: Rows<Id>,
}

impl Graph {
    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.nodes.strings.len(),
            self.symbol_count,
            self.outgoing.entries.len(),
        )
    }

    pub fn symbols_by_name(&self) -> impl Iterator<Item = (&str, &str)> {
        let mut names: Vec<_> = self.symbols.iter().collect();
        names.sort_unstable_by_key(|&(name, _)| name);
        names
            .into_iter()
            .flat_map(move |(name, ids)| ids.iter().map(move |&id| (self.id(id), name.as_ref())))
    }

    pub fn edges_by_source(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.nodes
            .strings
            .iter()
            .enumerate()
            .flat_map(move |(i, from)| {
                self.outgoing.row(i).iter().map(move |&(to, kind)| {
                    (
                        from.as_ref(),
                        self.id(to),
                        self.kinds.strings[kind as usize].as_ref(),
                    )
                })
            })
    }

    pub fn id(&self, node: Id) -> &str {
        &self.nodes.strings[node as usize]
    }

    pub fn traversal(&self) -> Traversal<'_> {
        Traversal {
            graph: self,
            visited: vec![false; self.nodes.strings.len()],
            queue: Vec::new(),
        }
    }
}

pub struct Traversal<'a> {
    graph: &'a Graph,
    visited: Vec<bool>,
    queue: Vec<Id>,
}

impl Traversal<'_> {
    fn visit(&mut self, id: Id) {
        if !self.visited[id as usize] {
            self.visited[id as usize] = true;
            self.queue.push(id);
        }
    }

    pub fn two_hops(&mut self, name: &str) -> [&[Id]; 3] {
        for id in self.queue.drain(..) {
            self.visited[id as usize] = false;
        }
        if let Some(ids) = self.graph.symbols.get(name) {
            for &id in ids {
                self.visit(id);
            }
        }
        let mut start = 0;
        let mut end = self.queue.len();
        let roots = end;
        for _ in 0..2 {
            for i in start..end {
                let node = self.queue[i] as usize;
                for &(id, _) in self.graph.outgoing.row(node) {
                    self.visit(id);
                }
                for &id in self.graph.incoming.row(node) {
                    self.visit(id);
                }
            }
            start = end;
            end = self.queue.len();
        }
        [
            &self.queue[..roots],
            &self.queue[roots..start],
            &self.queue[start..],
        ]
    }
}
