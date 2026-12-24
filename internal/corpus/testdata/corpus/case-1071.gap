fn ext calls std::fs::read, which is the external standard library, but gets a
CALLS edge to the local src/fs.rs read function that is never imported.
Meanwhile the calls crate::formatter::format_line() in c1,
formatter::format_line() in c2 and the super::super path in c3 are not
resolved to src/formatter.rs format_line.
