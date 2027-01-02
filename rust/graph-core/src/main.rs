fn main() -> std::io::Result<()> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--parse-worker")
    {
        return graph_core::serve_parser_worker();
    }
    graph_core::run()
}
