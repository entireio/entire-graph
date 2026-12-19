use super::*;

#[test]
fn neighbor_escapes_control_bytes_percent_and_utf8_only_in_tsv() {
    let id = "a ~%\t\n\x1b\x7fé";
    let mut line = Vec::new();
    neighbor(&mut line, 2, id).unwrap();
    assert_eq!(line, b"2\ta ~%25%09%0A%1B%7F%C3%A9\n");
    let input = encoded(&[&[id, "name"]]);
    let mut binary = Vec::new();
    dump(&read_graph(&input[..]).unwrap(), &mut binary).unwrap();
    assert_eq!(binary, input);
}

fn encoded(records: &[&[&str]]) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    for fields in records {
        let tag = match fields.len() {
            2 => 1,
            3 => 2,
            _ => panic!("bad test fixture"),
        };
        record(&mut bytes, tag, fields).unwrap();
    }
    bytes.push(0);
    bytes
}

#[test]
fn dump_groups_by_name_and_first_seen_source_preserving_input_ties() {
    let input = encoded(&[
        &["b", "a", "CALLS"],
        &["z", "é"],
        &["a", "b", "USES_TYPE"],
        &["b", "same"],
        &["a", "same"],
        &["a", "same"],
        &["b", "a", "CALLS"],
        &["b", "b", "IMPORTS"],
        &["z", ""],
    ]);
    let graph = read_graph(&input[..]).unwrap();
    assert_eq!(graph.counts(), (3, 5, 4));
    assert_eq!(graph.traversal().two_hops("")[0], &[2]);
    let mut bytes = Vec::new();
    dump(&graph, &mut bytes).unwrap();
    assert_eq!(
        bytes,
        encoded(&[
            &["z", ""],
            &["b", "same"],
            &["a", "same"],
            &["a", "same"],
            &["z", "é"],
            &["b", "a", "CALLS"],
            &["b", "a", "CALLS"],
            &["b", "b", "IMPORTS"],
            &["a", "b", "USES_TYPE"],
        ])
    );
}

#[test]
fn overlapping_two_hop_queries_preserve_bfs_order_and_reset_visited() {
    let input = encoded(&[
        &["file", "a", "DEFINES"],
        &["a", "b", "CALLS"],
        &["a", "a", "CALLS"],
        &["a", "b", "CALLS"],
        &["c", "d", "CALLS"],
        &["b", "x", "CALLS"],
        &["x", "far", "CALLS"],
        &["a", "load"],
        &["a", "load"],
        &["c", "load"],
    ]);
    let graph = read_graph(&input[..]).unwrap();
    let mut bfs = graph.traversal();
    let [roots, direct, second] = bfs.two_hops("load");
    assert_eq!(roots, &[1, 3]);
    assert_eq!(direct, &[2, 0, 4]);
    assert_eq!(second, &[5]);
    let mut output = Vec::new();
    query(
        &graph,
        &["load".into(), "Load".into(), "load".into()],
        &mut output,
    )
    .unwrap();
    assert_eq!(
        output,
        b"2 3 1 c7b986a66c327fc4\n0 0 0 cbf29ce484222325\n2 3 1 c7b986a66c327fc4\n"
    );
}

#[test]
fn empty_graph_accepts_queries() {
    let graph = read_graph(&b"EGR1\0"[..]).unwrap();
    assert_eq!(graph.counts(), (0, 0, 0));
    assert!(
        graph
            .traversal()
            .two_hops("anything")
            .iter()
            .all(|l| l.is_empty())
    );
}

#[test]
fn malformed_streams_fail_closed() {
    let input = encoded(&[&["a", "b", "CALLS"], &["b", "é"]]);
    for end in 0..input.len() {
        assert!(read_graph(&input[..end]).is_err());
    }
    for bytes in [
        &b"EGR0\0"[..],
        b"EGR1\0\0",
        b"EGR1\x03\0",
        b"EGR1\x01\x01\0\0\x01",
        b"EGR1\x01\x01\0\0\0\xff\0\0\0\0\0",
        &encoded(&[&["", "name"]]),
        &encoded(&[&["", "b", "CALLS"]]),
        &encoded(&[&["a", "", "CALLS"]]),
        &encoded(&[&["a", "b", ""]]),
    ] {
        assert!(read_graph(bytes).is_err());
    }
}
