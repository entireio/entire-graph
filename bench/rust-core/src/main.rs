mod graph;
#[cfg(feature = "source")]
mod input;
#[cfg(feature = "source")]
mod source;

use graph::{Builder, Graph};
use std::io::{self, BufReader, BufWriter, ErrorKind::InvalidData, Read, Write};

const MAGIC: &[u8; 4] = b"EGR1";

fn word(input: &mut impl Read) -> io::Result<[u8; 4]> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn field<'a>(input: &mut impl Read, buf: &'a mut Vec<u8>, minimum: usize) -> io::Result<&'a str> {
    let len = u32::from_le_bytes(word(input)?) as usize;
    if !(minimum..=16 * 1024 * 1024).contains(&len) {
        return Err(io::Error::new(InvalidData, "invalid field length"));
    }
    if len > buf.len() {
        buf.resize(len, 0);
    }
    let buf = &mut buf[..len];
    input.read_exact(buf)?;
    std::str::from_utf8(buf).map_err(|e| io::Error::new(InvalidData, e))
}

fn read_graph(mut input: impl Read) -> io::Result<Graph> {
    if &word(&mut input)? != MAGIC {
        return Err(io::Error::new(InvalidData, "expected EGR1"));
    }
    let mut builder = Builder::default();
    let (mut a, mut b, mut c) = (Vec::new(), Vec::new(), Vec::new());
    loop {
        let mut tag = [0];
        input.read_exact(&mut tag)?;
        match tag[0] {
            0 => {
                if input.read(&mut tag)? != 0 {
                    return Err(io::Error::new(InvalidData, "trailing bytes"));
                }
                return Ok(builder.finish());
            }
            1 => builder.symbol(field(&mut input, &mut a, 1)?, field(&mut input, &mut b, 0)?)?,
            2 => builder.edge(
                field(&mut input, &mut a, 1)?,
                field(&mut input, &mut b, 1)?,
                field(&mut input, &mut c, 1)?,
            )?,
            _ => return Err(io::Error::new(InvalidData, "unknown record tag")),
        }
    }
}

fn record(out: &mut impl Write, tag: u8, fields: &[&str]) -> io::Result<()> {
    out.write_all(&[tag])?;
    for text in fields {
        out.write_all(&(text.len() as u32).to_le_bytes())?;
        out.write_all(text.as_bytes())?;
    }
    Ok(())
}

fn dump(graph: &Graph, out: &mut impl Write) -> io::Result<()> {
    out.write_all(MAGIC)?;
    for (id, name) in graph.symbols_by_name() {
        record(out, 1, &[id, name])?;
    }
    for (from, to, kind) in graph.edges_by_source() {
        record(out, 2, &[from, to, kind])?;
    }
    out.write_all(&[0])
}

fn query(graph: &Graph, names: &[String], out: &mut impl Write) -> io::Result<()> {
    let mut traversal = graph.traversal();
    for name in names {
        let levels = traversal.two_hops(name);
        let mut hash = 14695981039346656037u64;
        for level in levels {
            for id in level {
                for byte in id.to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(1099511628211);
                }
            }
        }
        let [a, b, c] = levels.map(<[u32]>::len);
        writeln!(out, "{a} {b} {c} {hash:016x}")?;
    }
    Ok(())
}

fn neighbor(out: &mut impl Write, depth: usize, id: &str) -> io::Result<()> {
    write!(out, "{depth}\t")?;
    for byte in id.bytes() {
        if (b' '..=b'~').contains(&byte) && byte != b'%' {
            out.write_all(&[byte])?;
        } else {
            write!(out, "%{byte:02X}")?;
        }
    }
    writeln!(out)
}

type Loader<'a> = Box<dyn FnOnce() -> io::Result<Graph> + 'a>;

fn loader(args: &[String]) -> io::Result<(&[String], Loader<'_>)> {
    #[cfg(feature = "source")]
    if let [flag, root, jobs, rest @ ..] = args
        && flag == "--source"
    {
        let jobs = jobs
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=64).contains(n))
            .ok_or_else(|| io::Error::new(InvalidData, "expected 1..64 workers"))?;
        return Ok((rest, Box::new(move || source::build(root.as_ref(), jobs))));
    }
    Ok((
        args,
        Box::new(|| read_graph(BufReader::with_capacity(64 * 1024, io::stdin().lock()))),
    ))
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (args, load) = loader(&args)?;
    let mut out = BufWriter::with_capacity(64 * 1024, io::stdout().lock());
    match args {
        [] => {
            let graph = load()?;
            let (n, s, e) = std::hint::black_box(&graph).counts();
            writeln!(out, "{n} {s} {e}")?;
        }
        [mode] if mode == "dump" => dump(&load()?, &mut out)?,
        [mode, names @ ..] if mode == "query" && !names.is_empty() => {
            query(&load()?, names, &mut out)?
        }
        [mode, name] if mode == "neighbors" => {
            let graph = load()?;
            for (depth, level) in graph.traversal().two_hops(name).iter().enumerate() {
                for &id in *level {
                    neighbor(&mut out, depth, graph.id(id))?;
                }
            }
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "usage: rust-core [dump | query NAME... | neighbors NAME]",
            ));
        }
    }
    out.flush()
}

#[cfg(test)]
mod tests;
